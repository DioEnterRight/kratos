package app.kratos.mobile.brain

import android.Manifest
import android.app.AlarmManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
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
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.AlarmClock
import android.provider.Settings
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import app.kratos.mobile.R
import java.time.LocalDate
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import org.json.JSONObject

data class Outcome(val ok: Boolean, val text: String, val data: JSONObject? = null)

object AppVisibility { @Volatile var visible: Boolean = false }

/** Everything the phone can do to itself. Used by local intents, Gemini function calls and PC `do` ops. */
class Device(private val ctx: Context, private val speaker: (String) -> Unit) {
    private val main = Handler(Looper.getMainLooper())
    private var player: MediaPlayer? = null
    private var torchOn = false

    companion object {
        const val CH_ALERTS = "kratos_alerts"
        const val CH_LINK = "kratos_link"
        private var nid = 1000
    }

    init {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CH_ALERTS, ctx.getString(R.string.ch_alerts), NotificationManager.IMPORTANCE_HIGH))
        nm.createNotificationChannel(NotificationChannel(CH_LINK, ctx.getString(R.string.ch_link), NotificationManager.IMPORTANCE_LOW))
    }

    private fun canNotify() =
        Build.VERSION.SDK_INT < 33 || ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

    fun notify(title: String, text: String, tap: Intent? = null): Outcome {
        if (!canNotify()) return Outcome(false, "Notification permission is off.")
        val b = NotificationCompat.Builder(ctx, CH_ALERTS)
            .setSmallIcon(R.drawable.ic_stat).setContentTitle(title.take(80)).setContentText(text.take(300))
            .setStyle(NotificationCompat.BigTextStyle().bigText(text.take(600))).setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
        if (tap != null) b.setContentIntent(PendingIntent.getActivity(ctx, nid, tap, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
        ctx.getSystemService(NotificationManager::class.java).notify(nid++, b.build())
        return Outcome(true, "Notified.")
    }

    /** Starts an activity when the app is visible; otherwise offers a tap-to-open notification (Android blocks background launches). */
    private fun launch(i: Intent, done: String, title: String): Outcome {
        i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            if (AppVisibility.visible || Build.VERSION.SDK_INT < 29) {
                ctx.startActivity(i); Outcome(true, done)
            } else {
                val n = notify(title, "Tap to continue.", i)
                if (n.ok) Outcome(true, "$done (tap the notification)") else Outcome(false, "App is in the background and notifications are off.")
            }
        } catch (e: ActivityNotFoundException) {
            Outcome(false, "No app can do that on this phone.")
        } catch (e: SecurityException) {
            Outcome(false, "Not allowed on this phone.")
        }
    }

    fun openUrl(url: String): Outcome {
        if (!Intents.safeUrl(url)) return Outcome(false, "Blocked: only http, https, tel, mailto and geo links.")
        return launch(Intent(Intent.ACTION_VIEW, Uri.parse(url.trim())), "Opening it.", "Open link")
    }

    fun search(q: String): Outcome =
        launch(Intent(Intent.ACTION_VIEW, Uri.parse("https://www.google.com/search?q=" + Uri.encode(q))), "Searching.", "Search")

    fun dial(number: String?): Outcome {
        val i = if (number.isNullOrBlank()) Intent(Intent.ACTION_DIAL) else Intent(Intent.ACTION_DIAL, Uri.parse("tel:" + Uri.encode(number)))
        return launch(i, "Dialer opened. I never place calls myself.", "Dialer")
    }

    fun openApp(name: String): Outcome {
        val pm = ctx.packageManager
        val q = name.trim().lowercase()
        if (q.isEmpty()) return Outcome(false, "Which app?")
        val list = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
        val match = list.map { it to it.loadLabel(pm).toString().lowercase() }
            .filter { it.second == q || it.second.startsWith(q) || it.second.contains(q) }
            .minByOrNull { if (it.second == q) 0 else if (it.second.startsWith(q)) 1 else 2 }
            ?: return Outcome(false, "No app called \"$name\".")
        val li = pm.getLaunchIntentForPackage(match.first.activityInfo.packageName) ?: return Outcome(false, "Cannot launch ${match.second}.")
        return launch(li, "Opening ${match.second}.", "Open ${match.second}")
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
        val i = Intent(AlarmClock.ACTION_SET_TIMER).putExtra(AlarmClock.EXTRA_LENGTH, seconds.coerceAtMost(86400))
            .putExtra(AlarmClock.EXTRA_MESSAGE, label.ifBlank { "KRATOS" }).putExtra(AlarmClock.EXTRA_SKIP_UI, true)
        return launch(i, "Timer set: ${fmtDur(seconds)}.", "Timer")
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

    fun torch(on: Boolean): Outcome {
        val cm = ctx.getSystemService(CameraManager::class.java)
        val id = cm.cameraIdList.firstOrNull {
            val c = cm.getCameraCharacteristics(it)
            c.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true && c.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_BACK
        } ?: return Outcome(false, "This phone has no torch.")
        return try {
            cm.setTorchMode(id, on); torchOn = on
            Outcome(true, if (on) "Torch on." else "Torch off.")
        } catch (e: Exception) {
            Outcome(false, "Torch unavailable right now.")
        }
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
        am.setStreamVolume(AudioManager.STREAM_MUSIC, (pct * max / 100.0).toInt().coerceIn(0, max), AudioManager.FLAG_SHOW_UI)
        return Outcome(true, "Volume $pct%.")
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
        cm.setPrimaryClip(ClipData.newPlainText("KRATOS", text))
        return Outcome(true, "Copied.")
    }

    fun clipGet(): Outcome {
        val cm = ctx.getSystemService(ClipboardManager::class.java)
        val t = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString()
        return if (t == null) Outcome(false, "Clipboard is empty or not readable while the app is in the background.")
        else Outcome(true, t.take(4000), JSONObject().put("text", t.take(4000)))
    }

    fun say(text: String): Outcome { speaker(text); return Outcome(true, "Spoken.") }

    fun ring(on: Boolean): Outcome {
        main.post { stopRing() }
        if (!on) return Outcome(true, "Ring stopped.")
        main.post {
            try {
                val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM) ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
                val p = MediaPlayer()
                p.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build())
                p.setDataSource(ctx, uri)
                p.isLooping = true
                p.prepare(); p.start()
                player = p
                vibrator().vibrate(VibrationEffect.createWaveform(longArrayOf(0, 800, 600), 0))
                main.postDelayed({ stopRing() }, 120_000)
            } catch (e: Exception) { /* ring is best effort */ }
        }
        return Outcome(true, "Ringing. Say stop on the PC to end it.")
    }

    private fun vibrator(): Vibrator =
        if (Build.VERSION.SDK_INT >= 31) ctx.getSystemService(VibratorManager::class.java).defaultVibrator else @Suppress("DEPRECATION") ctx.getSystemService(Vibrator::class.java)

    fun stopRing() {
        try { player?.stop(); player?.release() } catch (_: Exception) {}
        player = null
        try { vibrator().cancel() } catch (_: Exception) {}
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
    }

    /** PC -> phone `do` ops. Unknown or disabled ops answer ok:false; arguments are validated here. */
    fun doOp(op: String, args: JSONObject, allowed: Set<String>): Outcome {
        if (op !in app.kratos.mobile.link.ALL_DO_OPS) return Outcome(false, "Unsupported op.")
        if (op !in allowed) return Outcome(false, "This op is switched off on the phone.")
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
            "volume" -> volume(args.optInt("level", -1).takeIf { it in 0..100 } ?: return Outcome(false, "level must be 0-100"), 0)
            "timer" -> timer(args.optInt("seconds"), args.optString("label"))
            "alarm" -> alarm(args.optInt("hour", -1), args.optInt("minute", -1), args.optString("label"))
            "dial" -> dial(args.optString("number").filter { it.isDigit() || it == '+' || it == '*' || it == '#' }.ifEmpty { null })
            else -> Outcome(false, "Unsupported op.")
        }
    }
}
