package app.kratos.mobile.ui

import android.os.Build
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import app.kratos.mobile.BuildConfig
import app.kratos.mobile.link.ALL_DO_OPS
import app.kratos.mobile.store.Accents
import app.kratos.mobile.store.Settings

private val opNames = mapOf(
    "notify" to "Show notifications",
    "say" to "Read messages aloud",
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
    "dial" to "Start calls (you press Call)",
)

data class SettingsUi(
    val settings: Settings = Settings(),
    /** Null: no PC is paired. */
    val pcName: String? = null,
    val pcLine: String = "",
    val hasKey: Boolean = false,
    val mic: Boolean = false,
    val notifications: Boolean = false,
    /** KRATOS control is switched on in Android's accessibility settings. */
    val control: Boolean = false,
    /** The paired PC is connected and too old to use this phone. */
    val oldPc: Boolean = false,
    /** Android lets the app run while the phone sleeps. */
    val unlimited: Boolean = false,
    /** This Android holds back such switches for apps that were installed from a file. */
    val restricts: Boolean = false,
)

class SettingsActions(
    val update: ((Settings) -> Settings) -> Unit = {},
    val background: (Boolean) -> Unit = {},
    val pair: () -> Unit = {},
    val unpair: () -> Unit = {},
    val assistant: () -> Unit = {},
    val mic: () -> Unit = {},
    val notifications: () -> Unit = {},
    val control: () -> Unit = {},
    val appInfo: () -> Unit = {},
    val unlimited: () -> Unit = {},
    /** False: this phone could not store it. */
    val saveKey: (String?) -> Boolean = { true },
    val getKey: () -> Unit = {},
)

@Composable
fun SettingsScreen(ui: SettingsUi, act: SettingsActions, scroll: ScrollState = rememberScrollState(), unpairAsked: Boolean = false) {
    val s = ui.settings
    var key by remember { mutableStateOf("") }
    var keyNote by remember { mutableStateOf("") }
    var unpairDialog by rememberSaveable { mutableStateOf(unpairAsked) }
    fun saveKey() {
        if (key.isBlank()) return
        keyNote = if (act.saveKey(key)) "Key saved." else "This phone could not store the key securely."
        key = ""
    }

    Page("Settings", scroll) {
        Section("Your PC") {
            if (ui.pcName == null) {
                LinkRow("Pair a PC", act.pair, sub = "This phone only, for now. Everything on Home works without one.")
            } else {
                Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(ui.pcName, color = K.text, style = T.body)
                    Text(ui.pcLine, color = K.sub, style = T.small)
                }
                HorizontalDivider(color = K.hairline)
                ToggleRow("Stay linked in the background", "Your PC reaches this phone while KRATOS is closed. Shows a quiet notification.", s.background, act.background)
                HorizontalDivider(color = K.hairline)
                if (s.background) {
                    LinkRow("Stay linked while the phone sleeps", act.unlimited, sub = "Lets KRATOS run without Android's battery limit.", value = if (ui.unlimited) "On" else "Off", glyph = Glyph.External)
                    HorizontalDivider(color = K.hairline)
                }
                LinkRow("Pair a different PC", act.pair)
                HorizontalDivider(color = K.hairline)
                LinkRow("Unpair", { unpairDialog = true }, color = K.bad, glyph = Glyph.Unlink)
            }
        }

        if (ui.pcName != null) Section("KRATOS control") {
            LinkRow(
                "Use the apps on this phone", act.control,
                sub = if (ui.oldPc) "Your PC needs a newer KRATOS for this." else if (ui.control && !ui.notifications) "Allow notifications below first: KRATOS only works here while its sign with Stop shows." else "Your PC reads the screen, taps and types here when you ask it to. Never passwords or bank apps, never while the phone is locked.",
                value = if (ui.control) "On" else "Off", glyph = Glyph.External,
            )
            if (!ui.control && ui.restricts) {
                HorizontalDivider(color = K.hairline)
                LinkRow("Android says \"Restricted setting\"?", act.appInfo, sub = "Close that message and tap here for App info. Tap the three dots at the top, then \"Allow restricted settings\". Then turn it on again.", glyph = Glyph.External)
            }
        }

        Section("Voice and language") {
            ToggleRow("Read replies aloud", null, s.spoken) { on -> act.update { it.copy(spoken = on) } }
            HorizontalDivider(color = K.hairline)
            Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Language you speak", color = K.text, style = T.body)
                val codes = listOf("system", "en", "hi")
                Segmented(listOf("System", "English", "हिन्दी"), codes.indexOf(s.lang).coerceAtLeast(0), { i -> act.update { it.copy(lang = codes[i]) } }, Modifier.fillMaxWidth())
            }
            HorizontalDivider(color = K.hairline)
            LinkRow("Use KRATOS as your phone's assistant", act.assistant, sub = "Choose KRATOS as the digital assistant, if your phone offers it.", glyph = Glyph.External)
        }

        Section("Appearance") {
            Row(Modifier.fillMaxWidth().padding(vertical = 8.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                Accents.colors.forEachIndexed { i, c -> Swatch(Accents.names[i], Color(c), i == s.accent) { act.update { it.copy(accent = i) } } }
            }
        }

        Section("What KRATOS may use") {
            fun word(on: Boolean) = if (on) "Allowed" else "Off"
            LinkRow("Microphone", act.mic, sub = "Only while you are talking to it.", value = word(ui.mic), glyph = Glyph.External)
            HorizontalDivider(color = K.hairline)
            LinkRow("Notifications", act.notifications, sub = "Alerts from your PC, timers and ringing.", value = word(ui.notifications), glyph = Glyph.External)
        }
        if (ui.pcName != null) Section("What your PC may do here") {
            ALL_DO_OPS.forEachIndexed { i, op ->
                if (i > 0) HorizontalDivider(color = K.hairline)
                ToggleRow(opNames[op] ?: op, null, op in s.allowedOps) { on -> act.update { it.copy(allowedOps = if (on) it.allowedOps + op else it.allowedOps - op) } }
            }
        }

        Section("Gemini key (optional)") {
            Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(
                    if (ui.hasKey) "Questions that are not phone commands go to Google. The key is stored encrypted on this phone."
                    else "Adds open questions without a PC. The key is stored encrypted on this phone and sent only to Google.",
                    color = K.sub, style = T.small,
                )
                Field(key, { key = it; keyNote = "" }, if (ui.hasKey) "Replace the key" else "Paste your key", Modifier.fillMaxWidth(), secret = true, action = ImeAction.Done, onDone = { saveKey() })
                if (key.isNotBlank()) KButton("Save key", { saveKey() }, Modifier.fillMaxWidth())
                if (keyNote.isNotEmpty()) Text(keyNote, color = K.sub, style = T.small)
            }
            HorizontalDivider(color = K.hairline)
            if (ui.hasKey) LinkRow("Remove the key", { act.saveKey(null); keyNote = "Key removed." }, color = K.bad, glyph = null)
            else LinkRow("Get a key from Google", act.getKey, glyph = Glyph.External)
        }

        Section("About") {
            Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("KRATOS ${BuildConfig.VERSION_NAME}", color = K.text, style = T.body)
                Text("Android ${Build.VERSION.RELEASE}. No account and no analytics.", color = K.sub, style = T.small)
            }
        }
    }

    if (unpairDialog) AlertDialog(
        onDismissRequest = { unpairDialog = false },
        title = { Text("Unpair ${ui.pcName ?: "your PC"}?") },
        text = { Text("This phone and the PC stop working together, and the key they share is deleted here. You can pair again at any time.") },
        confirmButton = { TextButton({ unpairDialog = false; act.unpair() }) { Text("Unpair", color = K.bad) } },
        dismissButton = { TextButton({ unpairDialog = false }) { Text("Cancel", color = K.text) } },
    )
}

@Composable
private fun Swatch(name: String, color: Color, on: Boolean, onPick: () -> Unit) {
    Column(
        Modifier.clip(RoundedCornerShape(12.dp)).selectable(on, role = Role.RadioButton, onClick = onPick).padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
            if (on) Box(Modifier.size(42.dp).border(2.dp, K.text, CircleShape))
            Box(Modifier.size(30.dp).clip(CircleShape).background(color))
        }
        Text(name, color = if (on) K.text else K.sub, style = T.tiny, maxLines = 1)
    }
}
