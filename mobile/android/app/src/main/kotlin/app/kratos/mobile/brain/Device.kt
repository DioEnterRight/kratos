package app.kratos.mobile.brain

import android.app.AlarmManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaPlayer
import android.media.RingtoneManager
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.AlarmClock
import android.provider.Settings
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.R
import java.time.LocalDate
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject

data class Outcome(val ok: Boolean, val text: String, val data: JSONObject? = null)

object AppVisibility { @Volatile var visible: Boolean = false }

/** Text from elsewhere may be a password: keyboards and previews must not show it. */
fun sensitiveClip(text: String): ClipData = ClipData.newPlainText("KRATOS", text).apply {
    description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
}

/** Everything the phone can do to itself. Used by local intents, Gemini function calls and PC `do` ops. */
/** `speaker` says the words and answers null, or says why it cannot. */
class Device(private val ctx: Context, private val speaker: (String) -> String?) {
    private val main = Handler(Looper.getMainLooper())
    private var player: MediaPlayer? = null
    private var alarmVolumeBefore: Int? = null
    private val autoStop = Runnable { stopRing() }
    /** Opens an activity while the app is not on screen; false when this phone does not let it. */
    var starter: (Intent) -> Boolean = { false }
    private val _ringing = MutableStateFlow(false)
    /** True while this phone is ringing, so the UI can offer to stop it. */
    val ringing: StateFlow<Boolean> = _ringing

    companion object {
        const val CH_ALERTS = "kratos_alerts"
        const val CH_LINK = "kratos_link"
        private const val RING_MS = 120_000L
        private const val DAY_S = 86_400
        /** Alerts outlive the app, so the numbers go on where an earlier run cannot have been. */
        private val ids = AtomicInteger((System.currentTimeMillis() / 1000).toInt())
        private const val RING_ID = 78
        private const val HELP = "Try: open WhatsApp, 5 minute timer, alarm 7 am, torch on, volume 40, battery, 12 x 7, " +
            "navigate to the station, play lofi, wifi settings, what time is it. Hinglish works too."
    }

    init {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CH_ALERTS, ctx.getString(R.string.ch_alerts), NotificationManager.IMPORTANCE_HIGH))
        nm.createNotificationChannel(NotificationChannel(CH_LINK, ctx.getString(R.string.ch_link), NotificationManager.IMPORTANCE_LOW))
    }

    /** Whether an alert would show: the app may post, and its channel is not switched off. */
    fun canNotify(): Boolean = NotificationManagerCompat.from(ctx).areNotificationsEnabled() &&
        ctx.getSystemService(NotificationManager::class.java).getNotificationChannel(CH_ALERTS)?.importance != NotificationManager.IMPORTANCE_NONE

    fun notify(title: String, text: String, tap: Intent? = null): Outcome {
        if (!canNotify()) return Outcome(false, "Turn on notifications for KRATOS first.")
        val id = ids.getAndIncrement()
        // on a locked screen only "new alert" shows: the words may be private
        val cover = NotificationCompat.Builder(ctx, CH_ALERTS)
            .setSmallIcon(R.drawable.ic_stat).setContentTitle("KRATOS").setContentText("New alert").build()
        val b = NotificationCompat.Builder(ctx, CH_ALERTS)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE).setPublicVersion(cover)
            .setSmallIcon(R.drawable.ic_stat).setContentTitle(title.take(80)).setContentText(text.take(300))
            .setStyle(NotificationCompat.BigTextStyle().bigText(text.take(600))).setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
        if (tap != null) b.setContentIntent(PendingIntent.getActivity(ctx, id, tap, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
        ctx.getSystemService(NotificationManager::class.java).notify(id, b.build())
        return Outcome(true, "Notified.")
    }

    /**
     * Starts an activity when the app is visible; otherwise offers a tap-to-open notification (Android
     * blocks background launches). Nothing has happened then, so it is not reported as done.
     */
    private fun launch(i: Intent, done: String, title: String, tapText: String = "Tap to continue."): Outcome {
        i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            if (AppVisibility.visible || Build.VERSION.SDK_INT < 29) {
                ctx.startActivity(i); Outcome(true, done)
            } else if (starter(i)) {
                Outcome(true, done)
            } else {
                val n = notify(title, tapText, i)
                if (n.ok) Outcome(false, "Not done yet. Tap the notification on the phone to finish.", JSONObject().put("waiting", true)) else Outcome(false, "Open KRATOS first, or turn on its notifications.")
            }
        } catch (e: ActivityNotFoundException) {
            Outcome(false, "No app can do that on this phone.")
        } catch (e: SecurityException) {
            Outcome(false, "This phone does not allow that.")
        }
    }

    fun openUrl(url: String): Outcome {
        if (!Intents.safeUrl(url)) return Outcome(false, "I only open web, phone, email and map links.")
        val uri = Uri.parse(url.trim()).normalizeScheme()
        // * and # make dialer codes, which can act on the phone by themselves
        if (uri.scheme == "tel" && uri.schemeSpecificPart.any { it == '*' || it == '#' }) return Outcome(false, "I do not open dialer codes.")
        // the person sees where it goes before tapping
        val where = uri.host ?: uri.schemeSpecificPart.substringBefore('?').take(60)
        return launch(Intent(Intent.ACTION_VIEW, uri), "Opening $where.", "Open link", "Tap to open $where")
    }

    fun navigate(place: String): Outcome {
        if (place.isBlank()) return Outcome(false, "Where to?")
        return launch(Intent(Intent.ACTION_VIEW, Uri.parse("geo:0,0?q=" + Uri.encode(place))), "Opening the map for $place.", "Directions")
    }

    fun play(query: String): Outcome =
        launch(Intent(Intent.ACTION_VIEW, Uri.parse("https://www.youtube.com/results?search_query=" + Uri.encode(query))), "Looking for $query on YouTube.", "YouTube")

    fun search(q: String): Outcome =
        launch(Intent(Intent.ACTION_VIEW, Uri.parse("https://www.google.com/search?q=" + Uri.encode(q))), "Searching.", "Search")

    fun dial(number: String?): Outcome {
        val digits = Intents.dialable(number)
        val i = if (digits.isEmpty()) Intent(Intent.ACTION_DIAL) else Intent(Intent.ACTION_DIAL, Uri.parse("tel:" + Uri.encode(digits)))
        return launch(i, "Dialer opened. I never place calls myself.", "Dialer")
    }

    fun openApp(name: String): Outcome {
        val pm = ctx.packageManager
        if (name.isBlank()) return Outcome(false, "Which app?")
        val icons = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val list = pm.queryIntentActivities(icons, 0)
        val labels = list.map { it.loadLabel(pm).toString() }
        val i = Intents.bestApp(labels, name) ?: return Outcome(false, "I could not find an app called $name.")
        // the icon that was matched: one package can have several
        val icon = list[i].activityInfo
        val out = launch(Intent(icons).setClassName(icon.packageName, icon.name), "Opening ${labels[i]}.", "Open ${labels[i]}")
        return if (out.ok) out.copy(data = JSONObject().put("package", icon.packageName)) else out
    }

    fun openSettings(page: String): Outcome {
        val action = when (page) {
            "wifi" -> Settings.ACTION_WIFI_SETTINGS
            "bluetooth" -> Settings.ACTION_BLUETOOTH_SETTINGS
            "display" -> Settings.ACTION_DISPLAY_SETTINGS
            "sound" -> Settings.ACTION_SOUND_SETTINGS
            "location" -> Settings.ACTION_LOCATION_SOURCE_SETTINGS
            "battery" -> Settings.ACTION_BATTERY_SAVER_SETTINGS
            "apps" -> Settings.ACTION_APPLICATION_SETTINGS
            else -> Settings.ACTION_SETTINGS
        }
        return launch(Intent(action), "Opening settings.", "Settings")
    }

    fun timer(seconds: Int, label: String): Outcome {
        if (seconds < 1) return Outcome(false, "Timer needs a length.")
        val s = seconds.coerceAtMost(DAY_S)
        val i = Intent(AlarmClock.ACTION_SET_TIMER).putExtra(AlarmClock.EXTRA_LENGTH, s)
            .putExtra(AlarmClock.EXTRA_MESSAGE, label.ifBlank { "KRATOS" }).putExtra(AlarmClock.EXTRA_SKIP_UI, true)
        return launch(i, "Timer set: ${fmtDur(s)}.", "Timer")
    }

    fun alarm(hour: Int, minute: Int, label: String): Outcome {
        if (hour !in 0..23 || minute !in 0..59) return Outcome(false, "That time is not valid.")
        val i = Intent(AlarmClock.ACTION_SET_ALARM).putExtra(AlarmClock.EXTRA_HOUR, hour).putExtra(AlarmClock.EXTRA_MINUTES, minute)
            .putExtra(AlarmClock.EXTRA_MESSAGE, label.ifBlank { "KRATOS" }).putExtra(AlarmClock.EXTRA_SKIP_UI, true)
        return launch(i, "Alarm set: %02d:%02d.".format(hour, minute), "Alarm")
    }

    private fun fmtDur(s: Int): String = when {
        s % 3600 == 0 -> "${s / 3600} h"
        s >= 3600 -> "${s / 3600} h ${(s % 3600) / 60} min"
        s % 60 == 0 -> "${s / 60} min"
        s > 60 -> "${s / 60} min ${s % 60} s"
        else -> "$s s"
    }

    fun torch(on: Boolean): Outcome = try {
        val cm = ctx.getSystemService(CameraManager::class.java)
        val id = cm.cameraIdList.firstOrNull {
            val c = cm.getCameraCharacteristics(it)
            c.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true && c.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_BACK
        }
        if (id == null) Outcome(false, "This phone has no torch.")
        else { cm.setTorchMode(id, on); Outcome(true, if (on) "Torch on." else "Torch off.") }
    } catch (e: Exception) {
        Outcome(false, "The torch is busy. Close the camera and try again.")
    }

    fun volume(level: Int?, delta: Int): Outcome {
        val am = ctx.getSystemService(AudioManager::class.java)
        val max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        val cur = am.getStreamVolume(AudioManager.STREAM_MUSIC)
        val pct = when {
            level != null -> level
            delta != 0 -> (cur * 100 / max + delta).coerceIn(0, 100)
            else -> return Outcome(true, "Volume is ${cur * 100 / max}%.")
        }
        return try {
            am.setStreamVolume(AudioManager.STREAM_MUSIC, (pct * max / 100.0).roundToInt().coerceIn(0, max), AudioManager.FLAG_SHOW_UI)
            Outcome(true, "Volume $pct%.")
        } catch (e: SecurityException) {
            Outcome(false, "Do Not Disturb is blocking volume changes.")
        }
    }

    fun battery(): Outcome {
        val i = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return Outcome(false, "Battery unknown.")
        val level = i.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) * 100 / i.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
        val st = i.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        val charging = st == BatteryManager.BATTERY_STATUS_CHARGING || st == BatteryManager.BATTERY_STATUS_FULL
        return Outcome(true, "Battery $level%${if (charging) ", charging" else ""}.", JSONObject().put("level", level).put("charging", charging))
    }

    fun clipSet(text: String): Outcome {
        val cm = ctx.getSystemService(ClipboardManager::class.java)
        cm.setPrimaryClip(sensitiveClip(text))
        return Outcome(true, "Copied.")
    }

    fun clipGet(): Outcome {
        val cm = ctx.getSystemService(ClipboardManager::class.java)
        val t = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString()
        return if (t == null) Outcome(false, "Clipboard is empty or not readable while the app is in the background.")
        else Outcome(true, t.take(4000), JSONObject().put("text", t.take(4000)))
    }

    fun say(text: String): Outcome = speaker(text)?.let { Outcome(false, it) } ?: Outcome(true, "Spoken.")

    fun ring(on: Boolean): Outcome {
        main.post {
            stopRing()
            if (on) startRing()
        }
        return Outcome(true, if (on) "Ringing for two minutes, or until it is stopped." else "Ring stopped.")
    }

    /** Main thread only. Loud on the alarm stream, so it is heard even with the ringer on silent. */
    private fun startRing() {
        _ringing.value = true
        main.postDelayed(autoStop, RING_MS)
        try {
            val am = ctx.getSystemService(AudioManager::class.java)
            alarmVolumeBefore = am.getStreamVolume(AudioManager.STREAM_ALARM)
            try { am.setStreamVolume(AudioManager.STREAM_ALARM, am.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0) } catch (_: SecurityException) {}
            val attrs = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build()
            @Suppress("DEPRECATION")
            vibrator().vibrate(VibrationEffect.createWaveform(longArrayOf(0, 800, 600), 0), attrs)
            // any of the three can be set to "None": the first one that opens is played
            player = listOf(RingtoneManager.TYPE_ALARM, RingtoneManager.TYPE_RINGTONE, RingtoneManager.TYPE_NOTIFICATION).firstNotNullOfOrNull { loop(it, attrs) }
        } catch (e: Exception) { /* best effort: the vibration may still be running */ }
        if (canNotify()) {
            val stop = PendingIntent.getBroadcast(
                ctx, RING_ID, Intent(ctx, StopRingReceiver::class.java),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val n = NotificationCompat.Builder(ctx, CH_ALERTS)
                .setSmallIcon(R.drawable.ic_stat).setContentTitle("Ringing this phone").setContentText("Tap to stop.")
                .setOngoing(true).setContentIntent(stop).addAction(0, "Stop", stop)
                .setSilent(true)
                .build()
            ctx.getSystemService(NotificationManager::class.java).notify(RING_ID, n)
        }
    }

    /** One of the phone's own sounds, playing over and over, or null when there is none to play. */
    private fun loop(type: Int, attrs: AudioAttributes): MediaPlayer? {
        val p = MediaPlayer()
        return try {
            p.setAudioAttributes(attrs)
            p.setDataSource(ctx, RingtoneManager.getDefaultUri(type))
            p.isLooping = true
            p.prepare()
            p.start()
            p
        } catch (_: Exception) {
            p.release()
            null
        }
    }

    private fun vibrator(): Vibrator =
        if (Build.VERSION.SDK_INT >= 31) ctx.getSystemService(VibratorManager::class.java).defaultVibrator
        else @Suppress("DEPRECATION") ctx.getSystemService(Vibrator::class.java)

    /** Main thread only. */
    fun stopRing() {
        main.removeCallbacks(autoStop)
        try { player?.stop() } catch (_: Exception) {}
        try { player?.release() } catch (_: Exception) {}
        player = null
        try { vibrator().cancel() } catch (_: Exception) {}
        alarmVolumeBefore?.let {
            try { ctx.getSystemService(AudioManager::class.java).setStreamVolume(AudioManager.STREAM_ALARM, it, 0) } catch (_: SecurityException) {}
        }
        alarmVolumeBefore = null
        ctx.getSystemService(NotificationManager::class.java).cancel(RING_ID)
        _ringing.value = false
    }

    fun timeText(): Outcome = Outcome(true, LocalTime.now().format(DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT)))
    fun dateText(): Outcome = Outcome(true, LocalDate.now().format(DateTimeFormatter.ofLocalizedDate(FormatStyle.FULL)))

    fun run(a: LocalAction): Outcome = when (a) {
        is LocalAction.OpenApp -> openApp(a.name)
        is LocalAction.Dial -> if (a.number == null && a.who != null) {
            // No contacts permission: never guess a number from a name.
            dial(null).let { Outcome(it.ok, "I cannot look up contacts. ${it.text}") }
        } else dial(a.number)
        is LocalAction.Timer -> timer(a.seconds, a.label)
        is LocalAction.Alarm -> alarm(a.hour, a.minute, a.label)
        is LocalAction.Torch -> torch(a.on)
        is LocalAction.Volume -> volume(a.level, a.delta)
        LocalAction.Battery -> battery()
        LocalAction.Time -> timeText()
        LocalAction.Date -> dateText()
        is LocalAction.OpenUrl -> openUrl(a.url)
        is LocalAction.Search -> search(a.query)
        is LocalAction.Settings -> openSettings(a.page)
        is LocalAction.Navigate -> navigate(a.place)
        is LocalAction.Play -> play(a.query)
        is LocalAction.Calc -> Outcome(true, a.result)
        LocalAction.Help -> Outcome(true, HELP)
    }

    /** PC -> phone `do` ops. Unknown or disabled ops answer ok:false; arguments are validated here. */
    fun doOp(op: String, args: JSONObject, allowed: Set<String>): Outcome {
        if (op !in app.kratos.mobile.link.ALL_DO_OPS) return Outcome(false, "This phone cannot do that.")
        if (op !in allowed) return Outcome(false, "That is switched off in KRATOS on the phone.")
        return when (op) {
            "notify" -> notify(args.optString("title", "KRATOS"), args.optString("text"))
            "say" -> say(args.optString("text").take(600))
            "ring" -> ring(args.optBoolean("on", true))
            "open_url" -> openUrl(args.optString("url"))
            "open_app" -> openApp(args.optString("name"))
            "torch" -> torch(args.optBoolean("on", true))
            "clip_set" -> clipSet(args.optString("text").take(20000))
            "clip_get" -> clipGet()
            "battery" -> battery()
            "volume" -> volume(args.optInt("level", -1).takeIf { it in 0..100 } ?: return Outcome(false, "Volume goes from 0 to 100."), 0)
            "timer" -> timer(args.optInt("seconds"), args.optString("label"))
            "alarm" -> alarm(args.optInt("hour", -1), args.optInt("minute", -1), args.optString("label"))
            "dial" -> dial(args.optString("number"))
            else -> Outcome(false, "This phone cannot do that.")
        }
    }
}

/** The "Stop" on the ringing notification. Not exported: only this app can send it. */
class StopRingReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        (context.applicationContext as KratosApp).device.stopRing()
    }
}
