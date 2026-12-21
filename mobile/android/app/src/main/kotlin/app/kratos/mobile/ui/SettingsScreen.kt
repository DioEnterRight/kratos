package app.kratos.mobile.ui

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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.ALL_DO_OPS
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.store.Accents
import app.kratos.mobile.svc.LinkService
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning

@Composable
fun SettingsScreen(app: KratosApp, onLink: (String) -> Unit) {
    val ctx = LocalContext.current
    val s by app.store.settings.collectAsState()
    val paired by app.store.paired.collectAsState()
    val status by app.link.status.collectAsState()
    val hasKey by app.store.hasGeminiKey.collectAsState()
    var paste by remember { mutableStateOf("") }
    var key by remember { mutableStateOf("") }
    var msg by remember { mutableStateOf("") }
    var opsOpen by remember { mutableStateOf(false) }

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text("Settings", color = K.text, fontSize = 34.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Light, modifier = Modifier.padding(top = 12.dp))

        Label("PC link")
        Glass(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (paired != null) {
                    Text("Paired with ${paired!!.pcName}", color = K.text, fontSize = 16.sp)
                    Text(when (val st = status) { is LinkStatus.Online -> "Online"; is LinkStatus.Offline -> "Offline: ${st.reason}"; LinkStatus.Connecting -> "Connecting"; LinkStatus.Unpaired -> "" }, color = K.sub, fontSize = 14.sp)
                    PillButton("Unpair", { LinkService.sync(ctx, false); app.link.unpair() }, Modifier.fillMaxWidth(), filled = false)
                } else {
                    Text("Not paired. On the PC open the pairing sheet, then scan its QR or paste its link.", color = K.sub, fontSize = 14.sp)
                    PillButton("Scan QR", {
                        try {
                            val o = GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
                            GmsBarcodeScanning.getClient(ctx, o).startScan()
                                .addOnSuccessListener { b -> b.rawValue?.let(onLink) ?: run { msg = "That QR has no text." } }
                                .addOnFailureListener { msg = "Scanner unavailable (${it.message ?: "Google Play services needed"}). Paste the link instead." }
                        } catch (e: Exception) { msg = "Scanner unavailable. Paste the link instead." }
                    }, Modifier.fillMaxWidth(), glyph = Glyph.Qr)
                    Field(paste, { paste = it }, "Paste kratos:// link", Modifier.fillMaxWidth())
                    PillButton("Pair with link", { onLink(paste.trim()); paste = "" }, Modifier.fillMaxWidth(), filled = false, enabled = paste.isNotBlank())
                }
                if (msg.isNotBlank()) Text(msg, color = K.warn, fontSize = 14.sp)
            }
        }
        ToggleRow("Keep the link alive", "Background service so the PC can ring or notify this phone.", s.background) {
            app.store.update { c -> c.copy(background = it) }; LinkService.sync(ctx, it && paired != null)
        }
        Glass(Modifier.fillMaxWidth().clickable(role = Role.Button) { opsOpen = !opsOpen }) {
            Column(Modifier.padding(16.dp)) {
                Text("What the PC may do on this phone (${s.allowedOps.size}/${ALL_DO_OPS.size})", color = K.text, fontSize = 16.sp)
                if (opsOpen) for (op in ALL_DO_OPS) ToggleRow(op.replace('_', ' '), null, op in s.allowedOps) { on ->
                    app.store.update { c -> c.copy(allowedOps = if (on) c.allowedOps + op else c.allowedOps - op) }
                }
            }
        }

        Label("Assistant")
        ToggleRow("Spoken replies", null, s.spoken) { app.store.update { c -> c.copy(spoken = it) } }
        Text("Language", color = K.sub, fontSize = 14.sp)
        Segmented(listOf("System", "English", "Hindi"), listOf("system", "en", "hi").indexOf(s.lang).coerceAtLeast(0), { app.store.update { c -> c.copy(lang = listOf("system", "en", "hi")[it]) } }, Modifier.fillMaxWidth())
        Text("Accent", color = K.sub, fontSize = 14.sp)
        Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            Accents.colors.forEachIndexed { i, c ->
                Box(
                    Modifier.size(48.dp).clip(CircleShape).background(Color(c)).then(if (i == s.accent) Modifier.border(3.dp, K.text, CircleShape) else Modifier)
                        .clickable(role = Role.RadioButton) { app.store.update { x -> x.copy(accent = i) } }
                        .semantics { contentDescription = Accents.names[i] + if (i == s.accent) ", selected" else "" },
                )
            }
        }

        Label("Gemini key (optional)")
        Glass(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(if (hasKey) "A key is stored, encrypted with this phone's Keystore." else "Adds open conversation on this phone. Without it, only phone commands work offline.", color = K.sub, fontSize = 14.sp)
                Field(key, { key = it }, if (hasKey) "Replace key" else "Paste API key", Modifier.fillMaxWidth(), secret = true)
                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    PillButton("Save", { app.store.setGeminiKey(key); key = ""; msg = "Key saved." }, Modifier.weight(1f), enabled = key.isNotBlank())
                    if (hasKey) PillButton("Remove", { app.store.setGeminiKey(null); msg = "Key removed." }, Modifier.weight(1f), filled = false)
                }
            }
        }
        Text("KRATOS ${app.packageManager.getPackageInfo(app.packageName, 0).versionName}", color = K.sub, fontSize = 12.sp, modifier = Modifier.padding(vertical = 12.dp))
        Box(Modifier.height(8.dp))
    }
}
