package app.kratos.mobile

import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.PredictiveBackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import app.kratos.mobile.brain.AppVisibility
import app.kratos.mobile.brain.Quote
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.link.NOT_A_CODE
import app.kratos.mobile.link.PairingLinks
import app.kratos.mobile.link.StopOrder
import app.kratos.mobile.link.samePc
import app.kratos.mobile.store.Accents
import app.kratos.mobile.svc.LinkService
import app.kratos.mobile.ui.HomeRoute
import app.kratos.mobile.ui.K
import app.kratos.mobile.ui.KratosTheme
import app.kratos.mobile.ui.PairSheet
import app.kratos.mobile.ui.PcRoute
import app.kratos.mobile.ui.SettingsRoute
import app.kratos.mobile.ui.Shell
import app.kratos.mobile.ui.StopControl
import app.kratos.mobile.ui.TAB_HOME
import app.kratos.mobile.ui.TAB_PC
import app.kratos.mobile.ui.TAB_SETTINGS
import app.kratos.mobile.ui.Target
import app.kratos.mobile.ui.homeBusy
import app.kratos.mobile.ui.rememberHaptic
import app.kratos.mobile.ui.rememberNotificationAsk

/** A rotation, a restore or a return from the recent apps brings the old intent back: it was already carried out. */
internal fun isNewRequest(restored: Boolean, flags: Int): Boolean = !restored && (flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0

class MainActivity : ComponentActivity() {
    private val incoming = mutableStateOf<String?>(null)
    private val goTo = mutableStateOf<Int?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // the app is always dark: never let a light system theme paint dark icons on it
        val bars = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(bars, bars)
        if (isNewRequest(savedInstanceState != null, intent?.flags ?: 0)) handle(intent)
        val app = application as KratosApp
        val startTab = when (intent?.getStringExtra("kratos.screen")) { "pc" -> TAB_PC; "settings" -> TAB_SETTINGS; else -> TAB_HOME }
        setContent { Root(app, startTab, incoming, goTo) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(intent: Intent?) {
        val app = application as KratosApp
        when (intent?.action) {
            Intent.ACTION_VIEW -> intent.dataString?.let { incoming.value = it }
            Intent.ACTION_ASSIST, ACTION_TALK -> { goTo.value = TAB_HOME; app.assistant.talkRequest.value = true }
            ACTION_PC -> goTo.value = TAB_PC
            ACTION_CONTROL -> goTo.value = TAB_SETTINGS
            Intent.ACTION_SEND -> quote(app, intent.getCharSequenceExtra(Intent.EXTRA_TEXT))
            Intent.ACTION_PROCESS_TEXT -> quote(app, intent.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT))
        }
    }

    /** Text from another app waits on Home for a question. Nothing happens with it until the person sends one. */
    private fun quote(app: KratosApp, text: CharSequence?) {
        Quote.of(text?.toString())?.let {
            app.assistant.quote.value = it
            goTo.value = TAB_HOME
        }
    }

    override fun onStart() {
        super.onStart()
        AppVisibility.visible = true
        val app = application as KratosApp
        app.link.onForeground()
        if (app.store.settings.value.background && app.store.paired.value != null) LinkService.sync(this, true)
    }

    override fun onStop() {
        AppVisibility.visible = false
        if (!isChangingConfigurations) (application as KratosApp).link.onBackground()
        super.onStop()
    }

    companion object {
        const val ACTION_TALK = "app.kratos.mobile.TALK"
        const val ACTION_PC = "app.kratos.mobile.PC"
        /** To the switch that lets the PC use this phone. */
        const val ACTION_CONTROL = "app.kratos.mobile.CONTROL"
    }
}

@Composable
private fun Root(app: KratosApp, startTab: Int, incoming: MutableState<String?>, goTo: MutableState<Int?>) {
    val s by app.store.settings.collectAsState()
    val paired by app.store.paired.collectAsState()
    val status by app.link.status.collectAsState()
    val pc by app.link.pc.collectAsState()
    val thinking by app.assistant.thinking.collectAsState()
    val pcBusy by app.assistant.pcBusy.collectAsState()
    val target by app.assistant.target.collectAsState()
    val speaking by app.speaker.speaking.collectAsState()
    var tab by rememberSaveable { mutableIntStateOf(startTab) }
    val pairing by app.pairing.state.collectAsState()
    val order by app.link.hardStop.order.collectAsState()
    var bad by rememberSaveable { mutableStateOf<String?>(null) }
    var hardStop by rememberSaveable { mutableStateOf(false) }
    var back by remember { mutableFloatStateOf(0f) }
    val haptic = rememberHaptic()
    // asked when it starts to matter (a PC that may notify), not at first launch
    val askNotifications = rememberNotificationAsk()
    val online = status is LinkStatus.Online

    fun offer(text: String) {
        // loopback addresses only mean something while developing
        val link = PairingLinks.parse(text, loopback = BuildConfig.DEBUG)
        if (link == null) { app.pairing.close(); bad = NOT_A_CODE } else { bad = null; app.pairing.offer(link) }
    }
    LaunchedEffect(pairing.done) {
        if (pairing.done) {
            app.pairing.close()
            haptic()
            app.assistant.pairAnother.value = false
            tab = TAB_PC
            askNotifications()
            if (app.store.settings.value.background) LinkService.sync(app, true)
        }
    }
    LaunchedEffect(order) {
        if (order == StopOrder.Heard) {
            app.link.hardStop.seen()
            haptic()
            Toast.makeText(app, "The PC is stopped.", Toast.LENGTH_LONG).show()
        }
    }
    LaunchedEffect(incoming.value) { incoming.value?.let { offer(it); incoming.value = null } }
    LaunchedEffect(goTo.value) { goTo.value?.let { tab = it; goTo.value = null } }

    PredictiveBackHandler(enabled = tab != TAB_HOME) { gesture ->
        try {
            gesture.collect { back = it.progress }
            tab = TAB_HOME
        } finally {
            back = 0f
        }
    }

    KratosTheme(Color(Accents.colors[s.accent])) {
        val hold: (() -> Unit)? = if (online) ({ hardStop = true }) else null
        val running = thinking || pcBusy || speaking || (online && pc?.busy == true)
        val stop = if (running) StopControl({ app.assistant.stop() }, hold) else null
        val homeStops = homeBusy(thinking, speaking, paired != null && target == Target.PC, online, pc)
        Shell(tab, { tab = it }, stop, homeStops, { back }) { t ->
            when (t) {
                TAB_HOME -> HomeRoute(app, hold) { tab = TAB_PC }
                TAB_PC -> PcRoute(app, stop) { offer(it) }
                else -> SettingsRoute(app, askNotifications) { tab = TAB_PC; app.assistant.pairAnother.value = true }
            }
        }
        bad?.let {
            AlertDialog(
                onDismissRequest = { bad = null },
                title = { Text("That code did not work") },
                text = { Text(it) },
                confirmButton = { TextButton({ bad = null }) { Text("OK") } },
            )
        }
        pairing.link?.let { link ->
            key(link.id) {
                val current = paired
                PairSheet(link, current?.pcName, current != null && link.samePc(current.hosts, current.port), pairing.busy, pairing.problem, { haptic(); app.pairing.start() }, { app.pairing.close() })
            }
        }
        // stays until the PC says it is halted, or it is clear that it does not
        val stopping = order == StopOrder.Waiting
        if (hardStop || stopping) AlertDialog(
            onDismissRequest = { hardStop = false },
            title = { Text("Hard stop the PC?") },
            text = { Text("Everything KRATOS is doing on the PC stops and stays stopped. This phone cannot undo it: only someone at the PC can release it.") },
            confirmButton = {
                TextButton({ hardStop = false; app.link.hardStop.give() }, enabled = !stopping) { Text(if (stopping) "Stopping" else "Hard stop", color = if (stopping) K.sub else K.bad) }
            },
            dismissButton = { if (!stopping) TextButton({ hardStop = false }) { Text("Cancel", color = K.text) } },
        )
        else if (order == StopOrder.Unheard) AlertDialog(
            onDismissRequest = { app.link.hardStop.seen() },
            title = { Text("The PC did not confirm the stop") },
            text = { Text("It may still be working. Use the PC to stop it. For the next 10 minutes this phone sends the stop again when the link comes back.") },
            confirmButton = { TextButton({ app.link.hardStop.seen() }) { Text("OK") } },
            dismissButton = { TextButton({ app.link.hardStop.withdraw() }) { Text("Do not send it again", color = K.text) } },
        )
    }
}
