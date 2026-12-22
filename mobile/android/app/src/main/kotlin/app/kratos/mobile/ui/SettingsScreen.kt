package app.kratos.mobile.ui

import android.content.Intent
import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import app.kratos.mobile.BuildConfig
import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.ALL_DO_OPS
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.store.Accents
import app.kratos.mobile.svc.LinkService

private val opNames = mapOf(
    "notify" to "Show notifications",
    "say" to "Speak out loud",
    "ring" to "Ring this phone",
    "open_url" to "Open links",
    "open_app" to "Open apps",
    "torch" to "Use the torch",
    "clip_set" to "Copy text to this phone",
    "clip_get" to "Read this phone's clipboard",
    "battery" to "Read the battery level",
    "volume" to "Change the volume",
    "timer" to "Start timers",
    "alarm" to "Set alarms",
    "dial" to "Open the dialer",
)

@Composable
fun SettingsScreen(app: KratosApp, onLink: (String) -> Unit, askNotifications: () -> Unit) {
    val ctx = LocalContext.current
    val s by app.store.settings.collectAsState()
    val paired by app.store.paired.collectAsState()
    val status by app.link.status.collectAsState()
    val hasKey by app.store.hasGeminiKey.collectAsState()
    var key by remember { mutableStateOf("") }
    var keyNote by remember { mutableStateOf("") }
    var opsOpen by rememberSaveable { mutableStateOf(false) }
    var unpairDialog by remember { mutableStateOf(false) }
    fun saveKey() {
        if (key.isBlank()) return
        keyNote = if (app.store.setGeminiKey(key)) "Key saved." else "This phone could not store the key securely."
        key = ""
    }

    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp),
        verticalArrangement = Arrangement.spacedBy(24.dp),
    ) {
        Text("Settings", color = K.text, style = T.screen, modifier = Modifier.padding(top = 16.dp).semantics { heading() })

        Section("Your PC") {
            val pc = paired
            if (pc == null) {
                Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Not paired. On the PC, open Phone in KRATOS settings, then scan the code or paste its link.", color = K.sub, style = T.small)
                    PairActions(onLink)
                }
            } else {
                Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(pc.pcName, color = K.text, style = T.body)
                    val line = when (val st = status) {
                        is LinkStatus.Online -> "Linked"
                        is LinkStatus.Offline -> st.reason
                        LinkStatus.Connecting -> "Linking"
                        LinkStatus.Unpaired -> "Not paired"
                    }
                    Text(line, color = K.sub, style = T.small)
                }
                HorizontalDivider(color = K.hairline)
                ToggleRow("Stay linked in the background", "Lets the PC ring or notify this phone while KRATOS is closed. Shows a notification.", s.background) { on ->
                    if (on) askNotifications()
                    app.store.update { c -> c.copy(background = on) }
                    LinkService.sync(ctx, on)
                }
                HorizontalDivider(color = K.hairline)
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 56.dp)
                        .clickable(role = Role.Button) { opsOpen = !opsOpen }
                        .semantics { stateDescription = if (opsOpen) "Expanded" else "Collapsed" }
                        .padding(vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("What the PC may do here", color = K.text, style = T.body)
                        Text("${s.allowedOps.size} of ${ALL_DO_OPS.size} allowed", color = K.sub, style = T.small)
                    }
                    GlyphIcon(if (opsOpen) Glyph.Up else Glyph.Down, K.sub, 20.dp)
                }
                if (opsOpen) for (op in ALL_DO_OPS) ToggleRow(opNames[op] ?: op, null, op in s.allowedOps) { on ->
                    app.store.update { c -> c.copy(allowedOps = if (on) c.allowedOps + op else c.allowedOps - op) }
                }
                HorizontalDivider(color = K.hairline)
                KButton("Unpair", { unpairDialog = true }, Modifier.fillMaxWidth().padding(vertical = 8.dp), tone = Tone.Tonal)
            }
        }

        Section("Voice") {
            ToggleRow("Speak replies", null, s.spoken) { app.store.update { c -> c.copy(spoken = it) }; if (!it) app.speaker.stop() }
            HorizontalDivider(color = K.hairline)
            Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Language you speak", color = K.text, style = T.body)
                val codes = listOf("system", "en", "hi")
                Segmented(listOf("System", "English", "Hindi"), codes.indexOf(s.lang).coerceAtLeast(0), { i -> app.store.update { c -> c.copy(lang = codes[i]) } }, Modifier.fillMaxWidth())
            }
            HorizontalDivider(color = K.hairline)
            Column(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(role = Role.Button) {
                    val pages = listOf(Settings.ACTION_VOICE_INPUT_SETTINGS, Settings.ACTION_SETTINGS)
                    for (page in pages) if (runCatching { ctx.startActivity(Intent(page)) }.isSuccess) break
                }.padding(vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
            ) {
                Text("Use KRATOS as your phone's assistant", color = K.text, style = T.body)
                Text("Opens system settings. Choose KRATOS as the digital assistant, if your phone offers it.", color = K.sub, style = T.small)
            }
        }

        Section("Colour") {
            Row(Modifier.fillMaxWidth().padding(vertical = 8.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                Accents.colors.forEachIndexed { i, c ->
                    val on = i == s.accent
                    Box(
                        Modifier.size(48.dp).clip(CircleShape)
                            .selectable(on, role = Role.RadioButton) { app.store.update { x -> x.copy(accent = i) } }
                            .semantics { contentDescription = Accents.names[i] },
                        contentAlignment = Alignment.Center,
                    ) {
                        if (on) Box(Modifier.size(44.dp).border(2.dp, K.text, CircleShape))
                        Box(Modifier.size(32.dp).clip(CircleShape).background(Color(c)))
                    }
                }
            }
        }

        Section("Ask anything on this phone") {
            Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(
                    if (hasKey) "A Gemini key is stored, encrypted on this phone. Questions that are not phone commands go to Google."
                    else "Optional. Add a Gemini API key to ask open questions without a PC. It is stored encrypted on this phone and sent only to Google.",
                    color = K.sub, style = T.small,
                )
                Field(key, { key = it }, if (hasKey) "Replace the key" else "Paste a Gemini API key", Modifier.fillMaxWidth(), secret = true, action = ImeAction.Done, onDone = { saveKey() })
                if (key.isNotBlank()) KButton("Save key", { saveKey() }, Modifier.fillMaxWidth())
                if (hasKey && key.isBlank()) KButton("Remove key", { app.store.setGeminiKey(null); keyNote = "Key removed." }, Modifier.fillMaxWidth(), tone = Tone.Tonal)
                if (keyNote.isNotEmpty()) Text(keyNote, color = K.sub, style = T.small)
            }
        }

        Section("About") {
            Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("KRATOS ${BuildConfig.VERSION_NAME}", color = K.text, style = T.body)
                Text("Android ${Build.VERSION.RELEASE}. Phone commands run on this phone and need no account.", color = K.sub, style = T.small)
            }
        }
        Box(Modifier.height(8.dp))
    }

    if (unpairDialog) AlertDialog(
        onDismissRequest = { unpairDialog = false },
        title = { Text("Unpair ${paired?.pcName ?: "your PC"}?") },
        text = { Text("The two devices stop controlling each other. You can pair again at any time.") },
        confirmButton = { TextButton({ unpairDialog = false; LinkService.sync(ctx, false); app.link.unpair() }) { Text("Unpair", color = K.bad) } },
        dismissButton = { TextButton({ unpairDialog = false }) { Text("Cancel") } },
    )
}
