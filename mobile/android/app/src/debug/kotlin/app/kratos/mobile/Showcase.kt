package app.kratos.mobile

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import app.kratos.mobile.brain.Quote
import app.kratos.mobile.link.PairingLink
import app.kratos.mobile.link.PcState
import app.kratos.mobile.link.Reply
import app.kratos.mobile.store.Accents
import app.kratos.mobile.store.Settings
import app.kratos.mobile.ui.ChatMsg
import app.kratos.mobile.ui.HomeActions
import app.kratos.mobile.ui.HomeScreen
import app.kratos.mobile.ui.HomeUi
import app.kratos.mobile.ui.KratosTheme
import app.kratos.mobile.ui.OrbField
import app.kratos.mobile.ui.OrbState
import app.kratos.mobile.ui.PairSheet
import app.kratos.mobile.ui.PcActions
import app.kratos.mobile.ui.PcLight
import app.kratos.mobile.ui.PcScreen
import app.kratos.mobile.ui.PcUi
import app.kratos.mobile.ui.QuoteSheet
import app.kratos.mobile.ui.ScreenViewer
import app.kratos.mobile.ui.SettingsActions
import app.kratos.mobile.ui.SettingsScreen
import app.kratos.mobile.ui.SettingsUi
import app.kratos.mobile.ui.Shell
import app.kratos.mobile.ui.StopControl
import app.kratos.mobile.ui.TAB_HOME
import app.kratos.mobile.ui.TAB_PC
import app.kratos.mobile.ui.TAB_SETTINGS

private const val LONG_NAME = "Workshop desktop on the second floor, left bench"
private const val LONG_REPLY = "There are three things in that report worth your time.\n\n" +
    "Revenue grew twelve percent on the prior period. Most of it came from renewals, which means the customers you already have " +
    "are staying, and only a little from the two new regions, which opened late in the quarter and have not had time to matter.\n\n" +
    "Costs stayed flat, but only because hiring slipped. Four roles that were planned for spring are still open, so expect the " +
    "same line to rise next quarter even if nothing else changes. The report mentions this once, on page nine.\n\n" +
    "The part to read yourself is the note on the supplier contract. It ends in March, the price is not fixed after that, and " +
    "nobody is named as responsible for the renewal. If you want, I can set a reminder for the first week of February and put " +
    "the relevant page on your PC."

private fun said(vararg lines: Pair<Boolean, String>) = lines.mapIndexed { i, (own, text) -> ChatMsg(i + 1, own, text) }

/** A drawing of a desktop, so the viewer shows something without any real screen in a public log. */
private fun desktop(): Bitmap = Bitmap.createBitmap(1280, 720, Bitmap.Config.ARGB_8888).also { b ->
    val c = Canvas(b); val p = Paint(Paint.ANTI_ALIAS_FLAG)
    p.shader = LinearGradient(0f, 0f, 1280f, 720f, 0xFF123A5A.toInt(), 0xFF3A2358.toInt(), Shader.TileMode.CLAMP); c.drawRect(0f, 0f, 1280f, 720f, p); p.shader = null
    p.color = 0xFFF4F6F8.toInt(); c.drawRoundRect(120f, 70f, 860f, 600f, 14f, 14f, p)
    p.color = 0xFFDDE3EA.toInt(); c.drawRoundRect(120f, 70f, 860f, 112f, 14f, 14f, p)
    p.color = 0xFF27313B.toInt(); p.textSize = 30f; c.drawText("Quarterly report, draft 4", 160f, 170f, p)
    p.textSize = 20f; p.color = 0xFF5A6673.toInt()
    listOf("Revenue grew 12% on the prior period,", "driven by renewals and two new regions.", "Costs stayed flat.", "Next: send to finance by Friday.").forEachIndexed { i, t -> c.drawText(t, 160f, 220f + i * 34, p) }
    p.color = 0xE6101418.toInt(); c.drawRoundRect(900f, 120f, 1180f, 420f, 14f, 14f, p)
    p.color = 0xFF9FB0C0.toInt(); listOf("Inbox", "Today", "Notes").forEachIndexed { i, t -> c.drawText(t, 930f, 170f + i * 44, p) }
    p.color = 0xF0101418.toInt(); c.drawRect(0f, 672f, 1280f, 720f, p)
    for (i in 0..5) { p.color = listOf(0xFF4D8DFF, 0xFFA66BFF, 0xFF5BE49B, 0xFFFFB454, 0xFFFF5C8A, 0xFFE8EEF5)[i].toInt(); c.drawRoundRect(520f + i * 42, 682f, 548f + i * 42, 710f, 7f, 7f, p) }
}

/**
 * Every screen in every state it can be in, fed with made-up data. `adb shell am start -n
 * app.kratos.mobile/.Showcase --es state approval` shows one. Debug builds only: the release has no
 * such activity.
 */
class Showcase : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val bars = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(bars, bars)
        val state = intent.getStringExtra("state") ?: "idle"
        val accent = Accents.names.indexOfFirst { it.equals(intent.getStringExtra("accent") ?: if (state.startsWith("violet")) "Violet" else "Cyan", true) }.coerceAtLeast(0)
        OrbField.veils // the whole core from the first picture on
        setContent { KratosTheme(Color(Accents.colors[accent])) { Show(state, accent) } }
    }
}

private val stop = StopControl({}, {})
private val linked = PcState(name = "Studio PC", cpu = 12, ram = 48, battery = 80, screen = true, can = setOf("quote"))
private val pcHome = HomeUi(pc = PcLight.Linked, toPc = true)
private val pcPage = PcUi(name = "Studio PC", light = PcLight.Linked, state = linked)
private val foreign = Quote.of("Your parcel could not be delivered. Open the link below within 24 hours and enter your card details to release it.\n\nhttps://parcel.example/release")!!

@Composable
private fun Home(ui: HomeUi, typed: String = "") = Shell(TAB_HOME, {}, if (ui.busy) stop else null) {
    HomeScreen(ui, HomeActions(hardStop = {}, copyQuoteToPc = if (ui.pc == PcLight.Linked) ({}) else null), rememberTextFieldState(typed))
}

@Composable
private fun Pc(ui: PcUi, down: Int = 0) = Shell(TAB_PC, {}, if (ui.state?.busy == true || ui.asking) stop else null) { PcScreen(ui, PcActions(), rememberTextFieldState(), scrolled(down)) }

@Composable
private fun Prefs(ui: SettingsUi, down: Int = 0, unpair: Boolean = false) = Shell(TAB_SETTINGS, {}, null) { SettingsScreen(ui, SettingsActions(), scrolled(down), unpair) }

@Composable
private fun scrolled(dp: Int): ScrollState { val px = with(LocalDensity.current) { (dp.dp * fontScale).roundToPx() }; return remember { ScrollState(px) } }

@Composable
private fun Show(state: String, accent: Int) {
    val prefs = SettingsUi(Settings(accent = accent), pcName = "Studio PC", pcLine = "Linked", mic = true, notifications = false)
    val code = PairingLink("p-1", ByteArray(32), 47815, listOf("192.168.1.20", "studio-pc.local"), "Studio PC")
    when (state) {
        "idle", "violet" -> Home(HomeUi())
        "idle-pc" -> Home(pcHome)
        "listening" -> Home(HomeUi(orb = OrbState.Listening, level = 0.6f, partial = "set a timer for ten"))
        "thinking" -> Home(pcHome.copy(orb = OrbState.Thinking, busy = true))
        "speaking" -> Home(pcHome.copy(orb = OrbState.Speaking, level = 0.6f, busy = true, messages = said(true to "What is on my screen?", false to "A report called Quarterly report, draft 4. The last line says it goes to finance by Friday.")))
        "speaking-core" -> Home(HomeUi(orb = OrbState.Speaking, level = 0.6f, busy = true))
        "working" -> Home(pcHome.copy(orb = OrbState.Working, busy = true))
        "stopped" -> Home(pcHome.copy(orb = OrbState.Stopped))
        "offline" -> Home(pcHome.copy(orb = OrbState.Offline, pc = PcLight.Away))
        "halted-home" -> Home(pcHome.copy(orb = OrbState.Stopped, halted = true))
        "approval-home" -> Home(pcHome.copy(orb = OrbState.Working, busy = true, needsOk = "Delete 3 files from Downloads, including report-final.docx"))
        "approval-chat" -> Home(pcHome.copy(orb = OrbState.Working, busy = true, needsOk = "Delete 3 files from Downloads, including report-final.docx", messages = said(true to "Clean up my downloads")))
        "ringing" -> Home(pcHome.copy(ringing = true))
        "linking" -> Home(pcHome.copy(orb = OrbState.Offline, pc = PcLight.Linking))
        "pc-elsewhere" -> Shell(TAB_HOME, {}, stop, homeStops = false) { HomeScreen(HomeUi(pc = PcLight.Linked), HomeActions(hardStop = {}), rememberTextFieldState()) }
        "offline-chat" -> Home(pcHome.copy(orb = OrbState.Offline, pc = PcLight.Away, messages = said(true to "Open the report", false to "It is open.")))
        "long-reply" -> Home(pcHome.copy(messages = said(true to "Open the report", false to "It is open.", true to "What should I know from it?", false to LONG_REPLY)))
        "hindi" -> Home(HomeUi(messages = said(true to "ठीक है, पाँच मिनट का टाइमर लगाओ", false to "Timer set: 5 min.", true to "आज मौसम कैसा रहेगा?", false to "आज दिन भर धूप रहेगी और तापमान छब्बीस डिग्री तक जाएगा। शाम को हल्की हवा चलेगी, इसलिए बाहर जाते समय एक जैकेट साथ रखें।")))
        "problem" -> Home(HomeUi(pc = PcLight.Away, messages = said(true to "Summarise my mail", false to "Your PC is not reachable right now. Offline I can handle apps, calls, timers, alarms, the torch, volume, maths, maps and the time.").let { it.dropLast(1) + it.last().copy(error = true) }, micOff = true))
        "quote" -> Home(pcHome.copy(quote = foreign))
        "quote-answer" -> Home(pcHome.copy(messages = listOf(ChatMsg(1, true, Quote.QUESTION, quote = foreign.text), ChatMsg(2, false, "It claims a parcel is waiting and asks for card details behind a link. That is a common way to steal cards. I would not open it.", note = "Answered on this phone"))))
        "quote-sheet" -> { Home(pcHome.copy(quote = foreign)); QuoteSheet(Quote.of(LONG_REPLY.repeat(4))!!, {}, {}) }
        "typing" -> Home(HomeUi(), "Remind me to call the workshop when I get home, and ask them whether the second bench is free on Thursday")
        "pc" -> Pc(pcPage)
        "pc-screen" -> Pc(pcPage.copy(shot = remember { desktop() }, reply = Reply("Chrome is open.")))
        "pc-loading" -> Pc(pcPage.copy(shotLoading = true))
        "pc-linking" -> Pc(pcPage.copy(light = PcLight.Linking, state = null))
        "pc-note" -> Pc(pcPage.copy(reply = Reply("It claims a parcel is waiting and asks for card details behind a link. I would not open it.", note = "Answered on this phone")))
        "pc-working" -> Pc(pcPage.copy(state = linked.copy(mode = "executing", cpu = 37), asking = true))
        "pc-end" -> Pc(pcPage, 4000)
        "pc-halted" -> Pc(pcPage.copy(state = linked.copy(mode = "halted", halted = true, screen = false)))
        "approval" -> Pc(pcPage.copy(state = linked.copy(pending = "Delete 3 files from your Downloads folder, including report-final.docx")))
        "long-name" -> Pc(pcPage.copy(name = LONG_NAME, state = linked.copy(name = LONG_NAME)))
        "link-lost" -> Pc(pcPage.copy(light = PcLight.Away, why = "The PC closed the link.", state = null))
        "unpaired" -> Pc(PcUi())
        "settings" -> Prefs(prefs)
        "control-off" -> Prefs(prefs.copy(restricts = true), 260)
        "control-on" -> Prefs(prefs.copy(control = true, unlimited = true, restricts = true), 260)
        "settings-unpaired" -> Prefs(prefs.copy(pcName = null))
        "appearance" -> Prefs(prefs, 640)
        "permissions" -> Prefs(prefs, 1120)
        "settings-end" -> Prefs(prefs.copy(hasKey = false), 6000)
        "unpair" -> Prefs(prefs, unpair = true)
        "viewer" -> { Pc(pcPage); ScreenViewer(remember { desktop() }, true, "", stop, {}, {}, {}, secure = false) }
        "pair" -> { Pc(PcUi()); PairSheet(code, null, false, false, null, {}, {}) }
        "pair-again" -> { Pc(pcPage); PairSheet(code, "Studio PC", true, false, null, {}, {}) }
        "pair-replace" -> { Pc(pcPage); PairSheet(code.copy(name = LONG_NAME), "Studio PC", false, false, "That pairing code was used or has expired. Make a new one on the PC.", {}, {}) }
        else -> error("no such state: $state")
    }
}
