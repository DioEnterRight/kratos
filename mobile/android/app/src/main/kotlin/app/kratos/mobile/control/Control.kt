package app.kratos.mobile.control

import android.accessibilityservice.AccessibilityService
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.MainActivity
import app.kratos.mobile.R
import app.kratos.mobile.brain.AppVisibility
import app.kratos.mobile.brain.Device
import app.kratos.mobile.brain.Outcome
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject

/**
 * Uses the apps on this phone for the paired PC: looks, taps, types and scrolls, one step at a time, and
 * answers each step with what the screen shows then. Everything it refuses, it refuses here, on the phone.
 */
class Control(private val ctx: Context, private val scope: CoroutineScope, private val device: Device) {
    private val step = Mutex()
    private val nm = ctx.getSystemService(NotificationManager::class.java)
    private var hide: Job? = null
    @Volatile private var stoppedAt = 0L
    @Volatile private var offeredAt = 0L

    /** Ends the requests that run on this phone and tells the PC to end its task. */
    var stopAll: () -> Unit = {}

    init {
        // above the quiet ones, so that Stop is there at one glance, and without a sound
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL, ctx.getString(R.string.ch_control), NotificationManager.IMPORTANCE_DEFAULT).apply { setSound(null, null); enableVibration(false) },
        )
        // answered once the switch is on; left there it would fold away the sign that carries Stop
        scope.launch { ControlService.on.collect { if (it) nm.cancel(OFFER) } }
        // an app that is not on screen may not open others, except through the service the person switched on
        device.starter = { intent -> if (check() != null) false else ControlService.live?.let { it.startActivity(intent); true } ?: false }
    }

    /** "Stop" on the phone: nothing more is touched from this moment, and the PC's task ends too. */
    fun stop() {
        stoppedAt = SystemClock.elapsedRealtime()
        nm.cancel(NOTE)
        stopAll()
    }

    /** What was asked before Stop does not open anything after it. */
    fun refuseOpening(): Outcome? = if (stopped()) refused(Refusal.Stopped) else null

    /** Switches KRATOS control off in Android's settings: the PC it was allowed for is gone. */
    fun withdraw() { ControlService.live?.disableSelf() }

    private fun stopped() = stoppedAt != 0L && SystemClock.elapsedRealtime() - stoppedAt < STOP_HOLDS_MS

    private fun refused(why: Refusal): Outcome {
        if (why == Refusal.Off) offer()
        return Outcome(false, why.text, JSONObject().put("why", why.code))
    }

    /** The PC has its own sentence for every reason. */
    private fun refused(why: String, screen: ScreenText? = null) =
        Outcome(false, "That did not work on the phone.", JSONObject().put("why", why).apply { if (screen != null) put("screen", screen.json()) })

    /** The switch is in Android's settings. It is offered on the phone at the moment it would have helped. */
    private fun offer() {
        val now = SystemClock.elapsedRealtime()
        if (offeredAt != 0L && now - offeredAt < OFFER_EVERY_MS) return
        offeredAt = now
        val page = Intent(ctx, MainActivity::class.java).setAction(MainActivity.ACTION_CONTROL).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (AppVisibility.visible) ctx.startActivity(page)
        else device.notify("Let your PC use this phone?", "Tap to turn on KRATOS control.", page, OFFER)
    }

    /** The sign with Stop would show: without it nobody could see or end what happens. */
    private fun signs(): Boolean = nm.areNotificationsEnabled() && nm.getNotificationChannel(CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE

    private fun check(): Refusal? {
        val s = ControlService.live
        val pm = ctx.getSystemService(android.os.PowerManager::class.java)
        val km = ctx.getSystemService(android.app.KeyguardManager::class.java)
        return refusal(locked = km.isKeyguardLocked, awake = pm.isInteractive, on = s != null, sign = signs(), stopped = stopped())
    }

    suspend fun run(op: String, args: JSONObject): Outcome = step.withLock {
        check()?.let { return refused(it) }
        val s = ControlService.live ?: return refused(Refusal.Off)
        using(s) {
            withTimeoutOrNull(STEP_MS) { act(s, op, args) } ?: refused("slow")
        }
    }

    /** Something was opened by another op: shows it, when that is allowed. */
    suspend fun shown(done: Outcome): Outcome = step.withLock {
        val s = ControlService.live
        if (s == null || check() != null) return done
        using(s) {
            val wanted = done.data?.optString("package").orEmpty()
            val start = SystemClock.elapsedRealtime()
            // an app that starts cold takes a while to show anything
            while (wanted.isNotEmpty() && s.front() != wanted && SystemClock.elapsedRealtime() - start < OPEN_MS) delay(60)
            s.rest(SystemClock.elapsedRealtime())
            answer(s, true, done.text, null)
        }
    }

    private suspend fun using(s: ControlService, work: suspend () -> Outcome): Outcome {
        hide?.cancel()
        s.watch(true)
        show()
        try {
            return work()
        } finally {
            // the next step usually follows within seconds: the sign stays until the PC has gone quiet
            hide = scope.launch {
                delay(IDLE_MS)
                nm.cancel(NOTE)
                ControlService.live?.watch(false)
            }
        }
    }

    private suspend fun act(s: ControlService, op: String, args: JSONObject): Outcome {
        val before = s.look()
        if (op == "screen") return Outcome(true, "", JSONObject().put("screen", before.json()))
        // leaving such an app is fine, using it is not
        val leaves = op == "back" || op == "home" || op == "recents"
        before.hidden?.let { if (!leaves) return refused(it.code, before) }
        val pin = Pin.from(args.optJSONObject("item"))
        val item = pin?.let { before.find(it) }
        val fits = before.fits(args.optString("app"), args.optString("mark"), args.optBoolean("held"))
        if (!leaves && (!fits || pin != null && item == null)) return refused("stale", before)
        val may: suspend () -> Boolean = { currentCoroutineContext().ensureActive(); check() == null }
        val start = SystemClock.elapsedRealtime()
        val problem = when (op) {
            "tap", "long_press" -> press(s, before, item, args, op == "long_press", may)
            "type" -> type(s, before, item, args, may)
            "scroll" -> s.scroll(before, args.optString("direction", "down"), item, before.pkg, may)
            "back" -> s.global(AccessibilityService.GLOBAL_ACTION_BACK, may)
            "home" -> s.global(AccessibilityService.GLOBAL_ACTION_HOME, may)
            "recents" -> s.global(AccessibilityService.GLOBAL_ACTION_RECENTS, may)
            else -> "failed"
        }
        check()?.let { return refused(it) }
        if (problem != null) return refused(problem, s.look())
        s.rest(start)
        return answer(s, true, "", before)
    }

    private suspend fun answer(s: ControlService, ok: Boolean, text: String, before: ScreenText?): Outcome {
        // locked or stopped meanwhile: what is on the screen stays there
        check()?.let { return Outcome(ok, it.text, JSONObject().put("why", it.code)) }
        val now = s.look()
        return Outcome(ok, text, JSONObject().put("changed", before == null || before.print != now.print).put("screen", now.json()))
    }

    private suspend fun press(s: ControlService, screen: ScreenText, item: Item?, args: JSONObject, long: Boolean, may: suspend () -> Boolean): String? {
        if (item != null) return if (!item.node.enabled) "greyed" else s.press(item, long, screen.pkg, may)
        val x = args.optInt("x", -1); val y = args.optInt("y", -1)
        // the PC judged what it saw there; something else in that place is not what it meant
        if (x !in 0..1000 || y !in 0..1000 || !args.has("over") || screen.at(x, y)?.text.orEmpty() != args.optString("over")) return "stale"
        return s.touch(x, y, long, screen.pkg, may)
    }

    private suspend fun type(s: ControlService, screen: ScreenText, item: Item?, args: JSONObject, may: suspend () -> Boolean): String? {
        val field = item ?: return "which_field"
        if (field.text == PASSWORD_FIELD) return "password"
        if (field.role != "field") return "not_field"
        s.fill(field, args.optString("text"), args.optBoolean("add"), screen.pkg, may)?.let { return it }
        if (!args.optBoolean("enter")) return null
        delay(120)
        return s.enter(field, may)
    }

    private fun show() {
        val stop = PendingIntent.getBroadcast(ctx, NOTE, Intent(ctx, StopControlReceiver::class.java), PendingIntent.FLAG_IMMUTABLE)
        nm.notify(
            NOTE,
            NotificationCompat.Builder(ctx, CHANNEL)
                .setSmallIcon(R.drawable.ic_stat).setContentTitle(ctx.getString(R.string.control_using)).setContentText(ctx.getString(R.string.control_using_text))
                .setOngoing(true).setSilent(true).setShowWhen(false).setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .addAction(0, ctx.getString(R.string.control_stop), stop)
                .build(),
        )
    }

    private companion object {
        const val CHANNEL = "kratos_control"
        const val NOTE = 79
        const val OFFER = 80
        /** The PC waits ten seconds for an answer. */
        const val STEP_MS = 8_500L
        const val OPEN_MS = 4_000L
        const val IDLE_MS = 8_000L
        const val STOP_HOLDS_MS = 20_000L
        const val OFFER_EVERY_MS = 20_000L
    }
}

/** The "Stop" on the notification. Not exported: only this app can send it. */
class StopControlReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) { (context.applicationContext as KratosApp).control.stop() }
}
