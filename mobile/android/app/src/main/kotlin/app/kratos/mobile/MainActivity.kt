package app.kratos.mobile

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.PredictiveBackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import app.kratos.mobile.brain.AppVisibility
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.link.MAX_CLIP
import app.kratos.mobile.link.NOT_A_CODE
import app.kratos.mobile.link.PairingLink
import app.kratos.mobile.link.PairingLinks
import app.kratos.mobile.store.Accents
import app.kratos.mobile.svc.LinkService
import app.kratos.mobile.ui.Glyph
import app.kratos.mobile.ui.GlyphIcon
import app.kratos.mobile.ui.HomeScreen
import app.kratos.mobile.ui.K
import app.kratos.mobile.ui.KratosTheme
import app.kratos.mobile.ui.LocalAccent
import app.kratos.mobile.ui.PcScreen
import app.kratos.mobile.ui.SettingsScreen
import app.kratos.mobile.ui.T
import app.kratos.mobile.ui.rememberHaptic
import kotlinx.coroutines.launch

private const val TAB_HOME = 0
private const val TAB_PC = 1
private const val TAB_SETTINGS = 2

class MainActivity : ComponentActivity() {
    private val incoming = mutableStateOf<String?>(null)
    private val goTo = mutableStateOf<Int?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // the app is always dark: never let a light system theme paint dark icons on it
        val bars = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(bars, bars)
        // a rotation or a restore must not run the same request again
        if (savedInstanceState == null) handle(intent)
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
            Intent.ACTION_SEND -> intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()?.trim()?.takeIf { it.isNotEmpty() }?.let {
                app.assistant.shared.value = it.take(MAX_CLIP)
            }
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
    }
}

@Composable
private fun Root(app: KratosApp, startTab: Int, incoming: MutableState<String?>, goTo: MutableState<Int?>) {
    val ctx = LocalContext.current
    val s by app.store.settings.collectAsState()
    val status by app.link.status.collectAsState()
    val shared by app.assistant.shared.collectAsState()
    val paired by app.store.paired.collectAsState()
    val accent = Color(Accents.colors[s.accent])
    var tab by rememberSaveable { mutableIntStateOf(startTab) }
    var pending by remember { mutableStateOf<PairingLink?>(null) }
    var bad by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var back by remember { mutableFloatStateOf(0f) }
    val scope = rememberCoroutineScope()
    val screens = rememberSaveableStateHolder()

    // asked when it starts to matter (a PC that may notify), not at first launch
    val notifications = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {}
    fun askNotifications() {
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(ctx, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    fun offer(text: String) {
        // loopback addresses only mean something while developing
        val link = PairingLinks.parse(text, loopback = BuildConfig.DEBUG)
        if (link == null) bad = NOT_A_CODE else { bad = null; pending = link }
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

    KratosTheme(accent) {
        Box(Modifier.fillMaxSize().background(K.bg)) {
            Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
                Box(Modifier.weight(1f).graphicsLayer { val k = 1f - 0.06f * back; scaleX = k; scaleY = k; alpha = 1f - 0.4f * back }) {
                    AnimatedContent(tab, transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) }, label = "screen") { t ->
                        // each screen keeps its typed text and scroll position while another is shown
                        screens.SaveableStateProvider(t) {
                            when (t) {
                                TAB_HOME -> HomeScreen(app) { tab = TAB_PC }
                                TAB_PC -> PcScreen(app) { offer(it) }
                                else -> SettingsScreen(app, { offer(it) }, { askNotifications() })
                            }
                        }
                    }
                }
                if (WindowInsets.ime.getBottom(LocalDensity.current) == 0) NavBar(tab) { tab = it }
            }
        }
        bad?.let {
            AlertDialog(
                onDismissRequest = { bad = null },
                title = { Text("Pairing") },
                text = { Text(it) },
                confirmButton = { TextButton({ bad = null }) { Text("OK") } },
            )
        }
        pending?.let { link ->
            val haptic = rememberHaptic()
            AlertDialog(
                onDismissRequest = { if (!busy) pending = null },
                title = { Text("Pair with ${link.name}?") },
                text = {
                    val current = paired
                    Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("This phone and ${link.name} will be able to control each other. Continue only if you have just started pairing on that PC.")
                        if (current != null) Text("This replaces your link with ${current.pcName}.", color = K.warn)
                        Text("Addresses\n" + link.hosts.joinToString("\n"), color = K.sub, style = T.small)
                    }
                },
                confirmButton = {
                    TextButton(enabled = !busy, onClick = {
                        haptic()
                        busy = true
                        scope.launch {
                            val result = app.link.pair(link)
                            busy = false
                            pending = null
                            result.onSuccess {
                                haptic()
                                tab = TAB_PC
                                askNotifications()
                                if (app.store.settings.value.background) LinkService.sync(app, true)
                            }.onFailure { bad = "Pairing did not finish. ${it.message.orEmpty()}" }
                        }
                    }) { Text(if (busy) "Pairing" else "Pair") }
                },
                dismissButton = { TextButton(enabled = !busy, onClick = { pending = null }) { Text("Cancel") } },
            )
        }
        shared?.let { text ->
            val online = status is LinkStatus.Online
            AlertDialog(
                onDismissRequest = { app.assistant.shared.value = null },
                title = { Text("Shared with KRATOS") },
                // all of it, so nothing is accepted unseen
                text = { Column(Modifier.verticalScroll(rememberScrollState())) { Text(text) } },
                confirmButton = {
                    TextButton({
                        app.assistant.shared.value = null
                        tab = TAB_HOME
                        app.assistant.askAbout(text)
                    }) { Text("Ask about it") }
                },
                dismissButton = {
                    TextButton(enabled = online, onClick = {
                        app.assistant.shared.value = null
                        app.scope.launch {
                            val done = try { app.link.clipSet(text); "Copied to the PC clipboard." } catch (e: LinkException) { e.message.orEmpty() }
                            android.widget.Toast.makeText(app, done, android.widget.Toast.LENGTH_SHORT).show()
                        }
                    }) { Text("Copy to PC") }
                },
            )
        }
    }
}

@Composable
private fun NavBar(tab: Int, onTab: (Int) -> Unit) {
    val a = LocalAccent.current
    Column {
        HorizontalDivider(color = K.hairline)
        Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            for ((label, glyph, i) in listOf(Triple("Home", Glyph.Home, TAB_HOME), Triple("PC", Glyph.Pc, TAB_PC), Triple("Settings", Glyph.Sliders, TAB_SETTINGS))) {
                val on = tab == i
                Column(
                    Modifier.weight(1f).heightIn(min = 56.dp).clip(CircleShape).selectable(on, role = Role.Tab) { onTab(i) },
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
                ) {
                    GlyphIcon(glyph, if (on) a else K.sub, 24.dp, Modifier.size(24.dp))
                    Text(label, color = if (on) K.text else K.sub, style = T.tiny, maxLines = 1)
                }
            }
        }
    }
}
