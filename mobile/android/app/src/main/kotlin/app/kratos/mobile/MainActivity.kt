package app.kratos.mobile

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import app.kratos.mobile.brain.AppVisibility
import app.kratos.mobile.brain.Device
import app.kratos.mobile.link.PairingLink
import app.kratos.mobile.link.PairingLinks
import app.kratos.mobile.store.Accents
import app.kratos.mobile.svc.LinkService
import app.kratos.mobile.ui.Glyph
import app.kratos.mobile.ui.GlyphIcon
import app.kratos.mobile.ui.Glass
import app.kratos.mobile.ui.HomeScreen
import app.kratos.mobile.ui.K
import app.kratos.mobile.ui.KratosTheme
import app.kratos.mobile.ui.LocalAccent
import app.kratos.mobile.ui.PcScreen
import app.kratos.mobile.ui.PillButton
import app.kratos.mobile.ui.SettingsScreen
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private val incoming = mutableStateOf<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // the app is always dark: never let a light system theme paint dark icons on it
        val bars = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(bars, bars)
        // a rotation or a restore must not offer the same pairing link again
        if (savedInstanceState == null) incoming.value = intent?.dataString
        handleStopRing(intent)
        val app = application as KratosApp
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            registerForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) {}.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        val startTab = when (intent?.getStringExtra("kratos.screen")) { "pc" -> 1; "settings" -> 2; else -> 0 }
        setContent { Root(app, startTab, incoming) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        intent.dataString?.let { incoming.value = it }
        handleStopRing(intent)
    }

    private fun handleStopRing(intent: Intent?) {
        if (intent?.getBooleanExtra(Device.EXTRA_STOP_RING, false) == true) (application as KratosApp).device.stopRing()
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
}

@Composable
private fun Root(app: KratosApp, startTab: Int, incoming: androidx.compose.runtime.MutableState<String?>) {
    val s by app.store.settings.collectAsState()
    val accent = Color(Accents.colors[s.accent])
    var tab by rememberSaveable { mutableIntStateOf(startTab) }
    var pending by remember { mutableStateOf<PairingLink?>(null) }
    var bad by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun offer(text: String) {
        val l = PairingLinks.parse(text)
        if (l == null) bad = "That is not a valid KRATOS pairing link." else { bad = null; pending = l }
    }
    LaunchedEffect(incoming.value) { incoming.value?.let { offer(it); incoming.value = null } }

    KratosTheme(accent) {
        Box(Modifier.fillMaxSize().background(K.bg)) {
            Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
                Box(Modifier.weight(1f)) {
                    when (tab) {
                        0 -> HomeScreen(app)
                        1 -> PcScreen(app) { tab = 2 }
                        else -> SettingsScreen(app) { offer(it) }
                    }
                }
                val imeUp = WindowInsets.ime.getBottom(LocalDensity.current) > 0
                if (!imeUp) NavBar(tab) { tab = it }
            }
        }
        bad?.let { AlertDialog(onDismissRequest = { bad = null }, title = { Text("Pairing") }, text = { Text(it) }, confirmButton = { TextButton({ bad = null }) { Text("OK") } }) }
        pending?.let { l ->
            AlertDialog(
                onDismissRequest = { if (!busy) pending = null },
                title = { Text("Pair with ${l.name}?") },
                text = { Text("This phone will link to ${l.name} at ${l.hosts.joinToString(", ")}. Only confirm if you started pairing on that PC just now.") },
                confirmButton = {
                    TextButton(enabled = !busy, onClick = {
                        busy = true
                        scope.launch {
                            val r = app.link.pair(l)
                            busy = false
                            r.onSuccess { pending = null; tab = 1; if (app.store.settings.value.background) LinkService.sync(app, true) }
                                .onFailure { pending = null; bad = "Pairing failed: ${it.message}" }
                        }
                    }) { Text(if (busy) "Pairing" else "Pair") }
                },
                dismissButton = { TextButton(enabled = !busy, onClick = { pending = null }) { Text("Cancel") } },
            )
        }
    }
}

@Composable
private fun NavBar(tab: Int, onTab: (Int) -> Unit) {
    val a = LocalAccent.current
    val items = listOf(Triple("Home", Glyph.Home, 0), Triple("PC", Glyph.Pc, 1), Triple("Settings", Glyph.Sliders, 2))
    Glass(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), radius = 30, strong = true) {
        Row(Modifier.padding(4.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
            for ((label, g, i) in items) {
                val on = tab == i
                Column(
                    Modifier.weight(1f).heightIn(min = 56.dp).clip(RoundedCornerShape(26.dp))
                        .clickable(role = Role.Tab) { onTab(i) }
                        .semantics { contentDescription = label + if (on) ", selected" else "" },
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
                ) {
                    GlyphIcon(g, if (on) a else K.sub, 24.dp)
                    Text(label, color = if (on) a else K.sub, fontSize = 12.sp)
                }
            }
        }
    }
}
