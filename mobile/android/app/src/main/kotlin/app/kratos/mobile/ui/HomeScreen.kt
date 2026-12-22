package app.kratos.mobile.ui

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.LocalActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.LinkStatus

@Composable
fun HomeScreen(app: KratosApp) {
    val ctx = LocalContext.current
    val act = LocalActivity.current
    val a = app.assistant
    val msgs by a.messages.collectAsState()
    val target by a.target.collectAsState()
    val thinking by a.thinking.collectAsState()
    val listening by a.listening.collectAsState()
    val partial by a.partial.collectAsState()
    val speaking by app.speaker.speaking.collectAsState()
    val link by app.link.status.collectAsState()
    val ringing by app.device.ringing.collectAsState()
    var text by remember { mutableStateOf("") }
    var problem by remember { mutableStateOf<String?>(null) }
    var micDenied by remember { mutableStateOf(false) }
    var rationale by remember { mutableStateOf(false) }

    val orb = when { listening -> OrbState.Listening; thinking -> OrbState.Thinking; speaking -> OrbState.Speaking; else -> OrbState.Idle }
    fun startMic() { a.startVoice { problem = it } }
    val perm = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        if (ok) { micDenied = false; startMic() } else micDenied = true
    }
    fun onMic() {
        if (listening) { a.stopVoice(); return }
        val granted = ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        when {
            granted -> startMic()
            act != null && androidx.core.app.ActivityCompat.shouldShowRequestPermissionRationale(act, Manifest.permission.RECORD_AUDIO) -> rationale = true
            else -> perm.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp)) {
        Row(Modifier.fillMaxWidth().padding(top = 8.dp).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("KRATOS", color = K.text, fontSize = 15.sp, letterSpacing = 4.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium, modifier = Modifier.weight(1f))
            val (c, s) = when (link) {
                is LinkStatus.Online -> K.ok to "PC linked"
                LinkStatus.Connecting -> K.warn to "Linking"
                is LinkStatus.Offline -> K.sub to "PC offline"
                LinkStatus.Unpaired -> K.sub to "Standalone"
            }
            Dot(c); Text("  $s", color = K.sub, fontSize = 13.sp)
        }
        Box(Modifier.fillMaxWidth().weight(0.9f)) { Orb(orb, LocalAccent.current) }
        Text(
            when {
                listening -> partial.ifBlank { "Listening" }
                thinking -> "Thinking"
                speaking -> "Speaking"
                else -> "Ready"
            },
            color = K.sub, fontSize = 14.sp, modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp), textAlign = androidx.compose.ui.text.style.TextAlign.Center,
        )
        Box(Modifier.fillMaxWidth().weight(1.15f)) {
            if (msgs.isEmpty()) Empty(app) { a.submit(it) }
            else LazyColumn(Modifier.fillMaxSize(), reverseLayout = true, verticalArrangement = Arrangement.spacedBy(10.dp)) {
                items(msgs.asReversed()) { m -> Bubble(m) }
            }
        }
        if (ringing) PillButton("Stop ringing", { app.device.stopRing() }, Modifier.fillMaxWidth().padding(vertical = 6.dp), glyph = Glyph.Stop)
        problem?.let { Text(it, color = K.bad, fontSize = 14.sp, modifier = Modifier.padding(vertical = 6.dp)) }
        if (micDenied) {
            Glass(Modifier.fillMaxWidth().padding(vertical = 6.dp), radius = 18) {
                Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Microphone is off. Typing still works.", color = K.text, fontSize = 15.sp)
                    PillButton("Open app settings", {
                        ctx.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", ctx.packageName, null)))
                    }, filled = false)
                }
            }
        }
        Segmented(listOf("This phone", "PC"), target.ordinal, { a.setTarget(Target.entries[it]) }, Modifier.fillMaxWidth().padding(vertical = 8.dp))
        Row(Modifier.fillMaxWidth().padding(bottom = 6.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
            Field(text, { text = it }, if (target == Target.PC) "Ask your PC" else "Ask or command", Modifier.weight(1f), onDone = { a.submit(text); text = "" })
            if (text.isBlank()) RoundGlyphButton(Glyph.Mic, if (listening) "Stop listening" else "Speak", ::onMic, size = 60)
            else RoundGlyphButton(Glyph.Send, "Send", { a.submit(text); text = "" }, size = 60)
        }
    }

    if (rationale) AlertDialog(
        onDismissRequest = { rationale = false },
        title = { Text("Microphone") },
        text = { Text("KRATOS listens only while you hold a voice request open, to turn speech into a command. Nothing is recorded by the app.") },
        confirmButton = { TextButton({ rationale = false; perm.launch(Manifest.permission.RECORD_AUDIO) }) { Text("Continue") } },
        dismissButton = { TextButton({ rationale = false }) { Text("Not now") } },
    )
}

@Composable
private fun Bubble(m: ChatMsg) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (m.fromUser) Arrangement.End else Arrangement.Start) {
        if (m.fromUser) Glass(Modifier.widthIn(max = 300.dp), radius = 20, strong = true) { Text(m.text, color = K.text, fontSize = 16.sp, modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp)) }
        else Text(m.text, color = if (m.error) K.bad else K.text, fontSize = 18.sp, lineHeight = 25.sp, modifier = Modifier.widthIn(max = 340.dp).padding(end = 16.dp))
    }
}

@Composable
private fun Empty(app: KratosApp, onTry: (String) -> Unit) {
    val paired by app.store.paired.collectAsState()
    Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Center) {
        Text("Say it or type it.", color = K.text, fontSize = 22.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Light)
        Text(
            if (paired != null) "Phone commands work offline. The PC target runs your PC." else "Phone commands work offline. Pair a PC or add a Gemini key in Settings for open questions.",
            color = K.sub, fontSize = 14.sp, modifier = Modifier.padding(top = 4.dp, bottom = 14.dp),
        )
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for (s in listOf("Battery", "5 minute timer", "Torch on")) {
                Box(
                    Modifier.heightIn(min = 44.dp).clip(RoundedCornerShape(22.dp)).background(K.glass).clickable { onTry(s) }.padding(horizontal = 14.dp),
                    contentAlignment = Alignment.Center,
                ) { Text(s, color = K.text, fontSize = 14.sp) }
            }
        }
    }
}
