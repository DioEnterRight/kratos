package app.kratos.mobile.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.WindowManager
import android.widget.Toast
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import app.kratos.mobile.KratosApp
import app.kratos.mobile.brain.sensitiveClip
import app.kratos.mobile.brain.clipTo
import app.kratos.mobile.control.ControlService
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.link.NO_PICTURE
import app.kratos.mobile.link.MAX_CLIP
import app.kratos.mobile.svc.LinkService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

// The live app behind the screens: collects its state, turns taps into calls. The screens themselves
// only know what they are given, so the debug showcase can put them into any state.

private fun granted(ctx: Context, permission: String) = ContextCompat.checkSelfPermission(ctx, permission) == PackageManager.PERMISSION_GRANTED

private fun openAppSettings(ctx: Context) =
    ctx.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", ctx.packageName, null)))

/**
 * The page of KRATOS control itself where this Android lets an app open it, else the list it is in with its
 * row marked, else the settings.
 */
private fun openControlSettings(ctx: Context) {
    val name = ComponentName(ctx, ControlService::class.java).flattenToString()
    val list = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).putExtra(":settings:fragment_args_key", name)
        .putExtra(":settings:show_fragment_args", Bundle().apply { putString(":settings:fragment_args_key", name) })
    val page = Intent("android.settings.ACCESSIBILITY_DETAILS_SETTINGS").putExtra(Intent.EXTRA_COMPONENT_NAME, name)
    for (i in listOf(page, list, Intent(Settings.ACTION_SETTINGS))) if (runCatching { ctx.startActivity(i) }.isSuccess) break
}

/** One tap on "Allow" in Android's own question; where it was allowed already, the list to take it back. */
@SuppressLint("BatteryLife") // a link that must answer at any time is what the exemption is for
private fun askForSleep(ctx: Context, allowed: Boolean) {
    val ask = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.fromParts("package", ctx.packageName, null))
    val list = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
    for (i in if (allowed) listOf(list) else listOf(ask, list)) if (runCatching { ctx.startActivity(i) }.isSuccess) return
    openAppSettings(ctx)
}

private fun light(paired: Boolean, status: LinkStatus): PcLight = when {
    !paired -> PcLight.None
    status is LinkStatus.Online -> PcLight.Linked
    status == LinkStatus.Connecting -> PcLight.Linking
    else -> PcLight.Away
}

/** How many times smaller a picture has to be opened to stay within a 4K screen; null when it is no picture. */
fun shrinkFor(width: Int, height: Int): Int? {
    if (width <= 0 || height <= 0) return null
    var by = 1
    while ((width / by).toLong() * (height / by) > 3840L * 2160) by *= 2
    return by
}

/** A few bytes can claim to be an enormous picture, so the size is read before anything is opened. */
private fun picture(bytes: ByteArray): Bitmap? {
    val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, o)
    o.inSampleSize = shrinkFor(o.outWidth, o.outHeight) ?: return null
    o.inJustDecodeBounds = false
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, o)
}

/** Asks once for notifications where Android wants to be asked. */
@Composable
fun rememberNotificationAsk(): () -> Unit {
    val ctx = LocalContext.current
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    return remember(ask) {
        { if (Build.VERSION.SDK_INT >= 33 && !granted(ctx, Manifest.permission.POST_NOTIFICATIONS)) ask.launch(Manifest.permission.POST_NOTIFICATIONS) }
    }
}

@Composable
fun HomeRoute(app: KratosApp, hardStop: (() -> Unit)?, openPc: () -> Unit) {
    val ctx = LocalContext.current
    val activity = LocalActivity.current
    val a = app.assistant
    val messages by a.messages.collectAsState()
    val target by a.target.collectAsState()
    val thinking by a.thinking.collectAsState()
    val stopped by a.stopped.collectAsState()
    val listening by a.listening.collectAsState()
    val partial by a.partial.collectAsState()
    val level by a.level.collectAsState()
    val problem by a.problem.collectAsState()
    val talk by a.talkRequest.collectAsState()
    val quote by a.quote.collectAsState()
    val heard by a.heard.collectAsState()
    val speaking by app.speaker.speaking.collectAsState()
    val beat by app.speaker.beat.collectAsState()
    val status by app.link.status.collectAsState()
    val pc by app.link.pc.collectAsState()
    val paired by app.store.paired.collectAsState()
    val ringing by app.device.ringing.collectAsState()
    val field = rememberTextFieldState()
    var micOff by remember { mutableStateOf(false) }
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    // allowed in the system settings meanwhile: the notice, which hides other news, has done its work
    LaunchedEffect(life) { if (granted(ctx, Manifest.permission.RECORD_AUDIO)) micOff = false }
    var why by remember { mutableStateOf(false) }
    /** The microphone was asked for by an intent, which any app can send, and not by a tap in here. */
    var outside by rememberSaveable { mutableStateOf(false) }

    val online = status is LinkStatus.Online
    val toPc = paired != null && target == Target.PC
    val askMic = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        micOff = !ok
        if (ok) a.startVoice(review = outside)
    }
    fun mic(fromIntent: Boolean = false) {
        outside = fromIntent
        when {
            listening -> a.stopVoice()
            granted(ctx, Manifest.permission.RECORD_AUDIO) -> { micOff = false; a.startVoice(review = outside) }
            activity != null && ActivityCompat.shouldShowRequestPermissionRationale(activity, Manifest.permission.RECORD_AUDIO) -> why = true
            else -> askMic.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    LaunchedEffect(talk) {
        if (talk) {
            a.talkRequest.value = false
            if (!listening) mic(fromIntent = true)
        }
    }
    LaunchedEffect(heard) {
        heard?.let {
            a.heard.value = null
            field.setTextAndPlaceCursorAtEnd("${field.text} $it".trim())
        }
    }

    HomeScreen(
        HomeUi(
            orb = homeOrb(listening, speaking, thinking, stopped, toPc, online, pc),
            needsOk = if (toPc && online && !listening) pc?.pending else null,
            level = if (listening) level else if (speaking) beat else 0f,
            partial = partial, messages = messages, pc = light(paired != null, status), toPc = toPc,
            busy = homeBusy(thinking, speaking, toPc, online, pc),
            quote = quote, ringing = ringing, problem = problem, micOff = micOff, halted = toPc && pc?.halted == true,
        ),
        HomeActions(
            mic = { mic() }, send = { a.submit(it, toPc) }, stop = { a.stop() }, hardStop = hardStop,
            newChat = { a.newChat() }, openPc = openPc, target = { a.setTarget(it) }, quote = { a.quote.value = it },
            copyQuoteToPc = if (!online) null else ({
                val q = quote
                if (q != null) app.scope.launch {
                    val done = try { app.link.clipSet(q.text); a.quote.value = null; if (q.whole) "Copied to the PC clipboard." else "Sent the first %,d characters.".format(MAX_CLIP) } catch (e: LinkException) { e.message.orEmpty() }
                    Toast.makeText(app, done, Toast.LENGTH_SHORT).show()
                }
            }),
            stopRing = { app.device.stopRing() }, retry = { app.link.retry() }, appSettings = { openAppSettings(ctx) },
        ),
        field,
    )
    if (why) AlertDialog(
        onDismissRequest = { why = false },
        title = { Text("Use the microphone?") },
        text = { Text("KRATOS listens only while a voice request is open, to turn your words into a command. It does not keep recordings.") },
        confirmButton = { TextButton({ why = false; askMic.launch(Manifest.permission.RECORD_AUDIO) }) { Text("Continue") } },
        dismissButton = { TextButton({ why = false }) { Text("Not now", color = K.text) } },
    )
}

@Composable
fun PcRoute(app: KratosApp, stop: StopControl?, onLink: (String) -> Unit) {
    val ctx = LocalContext.current
    val activity = LocalActivity.current
    val scope = rememberCoroutineScope()
    val status by app.link.status.collectAsState()
    val pc by app.link.pc.collectAsState()
    val paired by app.store.paired.collectAsState()
    val reply by app.assistant.pcReply.collectAsState()
    val asking by app.assistant.pcBusy.collectAsState()
    val quote by app.assistant.quote.collectAsState()
    val another by app.assistant.pairAnother.collectAsState()
    val field = rememberTextFieldState()
    var shot by remember { mutableStateOf<Bitmap?>(null) }
    var shotError by remember { mutableStateOf("") }
    var loading by remember { mutableStateOf(false) }
    var viewing by remember { mutableStateOf(false) }
    var live by remember { mutableStateOf(false) }
    var note by remember { mutableStateOf("") }
    val online = status is LinkStatus.Online
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()

    suspend fun grab() {
        if (loading) return
        loading = true
        try {
            val bytes = app.link.screen()
            val bmp = withContext(Dispatchers.Default) { picture(bytes) }
            if (bmp != null) { shot = bmp; shotError = "" } else shotError = NO_PICTURE
        } catch (e: LinkException) {
            shotError = if (e.code == "screen_off") "Screen viewing is off. Allow it on the PC, in Settings, Phone." else e.message.orEmpty()
        } finally {
            loading = false
        }
    }
    // the PC's screen stays out of screenshots, screen recordings and the recent-apps preview
    val window = activity?.window
    val showing = shot != null
    DisposableEffect(showing) {
        if (showing) window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        onDispose { if (showing) window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE) }
    }
    // never keep a picture of a PC this phone is no longer linked to
    LaunchedEffect(paired?.id) { shot = null; shotError = ""; viewing = false; live = false; note = "" }
    // switched off at the PC: the last picture goes too. Either way an old problem with it is settled.
    LaunchedEffect(pc?.screen) {
        shotError = ""
        if (pc?.screen == false) { shot = null; viewing = false; live = false }
    }
    LaunchedEffect(live, viewing, online, life) {
        while (live && viewing && online && life.isAtLeast(Lifecycle.State.RESUMED)) {
            grab()
            delay(2_000)
        }
    }
    LaunchedEffect(note) { if (note.isNotEmpty()) { delay(4_000); note = "" } }

    if (another && paired != null) {
        DisposableEffect(Unit) {
            // turning the phone also ends this composition, but not what the person came for
            onDispose { if (activity?.isChangingConfigurations != true) app.assistant.pairAnother.value = false }
        }
        PairAnother(paired?.pcName.orEmpty(), onLink) { app.assistant.pairAnother.value = false }
        return
    }
    PcScreen(
        PcUi(
            name = paired?.pcName, light = light(paired != null, status), why = (status as? LinkStatus.Offline)?.reason.orEmpty(),
            state = pc, shot = shot.takeIf { online }, shotLoading = loading, shotError = shotError, reply = reply, asking = asking, quote = quote, clipNote = note,
        ),
        PcActions(
            pair = onLink, retry = { app.link.retry() }, ask = { app.assistant.askPcOnly(it) }, quote = { app.assistant.quote.value = it },
            screen = { if (shot == null) scope.launch { grab() } else viewing = true },
            clipSend = {
                val cm = ctx.getSystemService(ClipboardManager::class.java)
                val t = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString().orEmpty()
                if (t.isBlank()) note = "This phone's clipboard is empty." else scope.launch {
                    note = try { app.link.clipSet(t.clipTo(MAX_CLIP)); if (t.length > MAX_CLIP) "Sent the first %,d characters.".format(MAX_CLIP) else "Sent to the PC clipboard." } catch (e: LinkException) { e.message.orEmpty() }
                }
            },
            clipFetch = {
                scope.launch {
                    note = try {
                        val all = app.link.clipGet()
                        val t = all.clipTo(MAX_CLIP)
                        if (t.isBlank()) "The PC clipboard is empty."
                        // Android throws when another app's clipboard rules or its own limits say no
                        else if (runCatching { ctx.getSystemService(ClipboardManager::class.java).setPrimaryClip(sensitiveClip(t)) }.isFailure) "This phone did not accept the text."
                        else if (t.length < all.length) "Copied the first %,d characters.".format(MAX_CLIP) else "Copied to this phone."
                    } catch (e: LinkException) { e.message.orEmpty() }
                }
            },
        ),
        field,
    )
    val picture = shot
    if (viewing && picture != null && online) {
        ScreenViewer(picture, live, shotError, stop, { live = it }, { scope.launch { grab() } }, { viewing = false; live = false })
    }
}

@Composable
fun SettingsRoute(app: KratosApp, askNotifications: () -> Unit, onPair: () -> Unit) {
    val ctx = LocalContext.current
    val activity = LocalActivity.current
    val s by app.store.settings.collectAsState()
    val paired by app.store.paired.collectAsState()
    val status by app.link.status.collectAsState()
    val hasKey by app.store.hasGeminiKey.collectAsState()
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    // read again on every return: the person may have changed them in the system settings
    val mic = remember(life) { granted(ctx, Manifest.permission.RECORD_AUDIO) }
    val notifications = remember(life) { app.device.canNotify() }
    val unlimited = remember(life) { ctx.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(ctx.packageName) }
    val control by ControlService.on.collectAsState()
    val pc by app.link.pc.collectAsState()
    val askMic = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        // refused for good: Android no longer asks, so only its settings can change it
        if (!ok && activity != null && !ActivityCompat.shouldShowRequestPermissionRationale(activity, Manifest.permission.RECORD_AUDIO)) openAppSettings(ctx)
    }
    SettingsScreen(
        SettingsUi(
            settings = s, pcName = paired?.pcName, hasKey = hasKey, mic = mic, notifications = notifications,
            control = control, oldPc = pc?.let { "control" !in it.can } == true, unlimited = unlimited, restricts = Build.VERSION.SDK_INT >= 33,
            pcLine = when (val st = status) {
                is LinkStatus.Online -> "Linked"
                is LinkStatus.Offline -> st.reason
                LinkStatus.Connecting -> "Linking"
                LinkStatus.Unpaired -> "Not paired"
            },
        ),
        SettingsActions(
            update = { f -> app.store.update(f); if (!app.store.settings.value.spoken) app.speaker.stop() },
            background = { on ->
                if (on) askNotifications()
                app.store.update { it.copy(background = on) }
                LinkService.sync(ctx, on)
            },
            pair = onPair,
            unpair = { LinkService.sync(ctx, false); app.link.unpair() },
            assistant = {
                for (page in listOf(Settings.ACTION_VOICE_INPUT_SETTINGS, Settings.ACTION_SETTINGS)) if (runCatching { ctx.startActivity(Intent(page)) }.isSuccess) break
            },
            mic = { if (mic) openAppSettings(ctx) else askMic.launch(Manifest.permission.RECORD_AUDIO) },
            notifications = {
                val page = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, ctx.packageName)
                if (runCatching { ctx.startActivity(page) }.isFailure) openAppSettings(ctx)
            },
            control = { openControlSettings(ctx) },
            appInfo = { openAppSettings(ctx) },
            unlimited = { askForSleep(ctx, unlimited) },
            saveKey = { k -> app.store.setGeminiKey(k).also { if (it) app.mind.forget() } },
            getKey = { runCatching { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://aistudio.google.com/apikey"))) } },
        ),
    )
}
