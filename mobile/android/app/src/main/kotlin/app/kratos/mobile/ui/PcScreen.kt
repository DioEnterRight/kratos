package app.kratos.mobile.ui

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.LinkStatus
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun PcScreen(app: KratosApp, onOpenSettings: () -> Unit) {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val scope = rememberCoroutineScope()
    val status by app.link.status.collectAsState()
    val pc by app.link.pc.collectAsState()
    val paired by app.store.paired.collectAsState()
    val reply by app.assistant.pcReply.collectAsState()
    val busy by app.assistant.pcBusy.collectAsState()
    var q by remember { mutableStateOf("") }
    var shot by remember { mutableStateOf<Bitmap?>(null) }
    var shotMsg by remember { mutableStateOf("Show the PC screen") }
    var loading by remember { mutableStateOf(false) }
    var note by remember { mutableStateOf("") }
    var hardDialog by remember { mutableStateOf(false) }
    val online = status is LinkStatus.Online

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Text("PC", color = K.text, fontSize = 34.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Light, modifier = Modifier.padding(top = 12.dp))

        Glass(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Dot(if (online) K.ok else if (status == LinkStatus.Connecting) K.warn else K.sub)
                    Text(
                        "  " + when (val s = status) {
                            is LinkStatus.Online -> "Linked to ${paired?.pcName ?: "PC"}"
                            LinkStatus.Connecting -> "Linking to ${paired?.pcName ?: "PC"}"
                            is LinkStatus.Offline -> "Offline: ${s.reason}"
                            LinkStatus.Unpaired -> "Not paired"
                        }, color = K.text, fontSize = 16.sp,
                    )
                }
                if (paired == null) {
                    Text("Pair once and either device can control the other.", color = K.sub, fontSize = 14.sp)
                    PillButton("Pair a PC", onOpenSettings, Modifier.padding(top = 6.dp))
                }
            }
        }

        if (online && pc != null) {
            val s = pc!!
            if (s.halted) Banner("Hard stop is latched. Only the PC itself can release it.", K.bad)
            s.pending?.let { Banner("Needs approval: $it. Approve on the PC.", K.warn) }
            Glass(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row { Text("Mode", color = K.sub, modifier = Modifier.weight(1f)); Text(s.mode, color = K.text) }
                    Row { Text("Brain", color = K.sub, modifier = Modifier.weight(1f)); Text(s.brain.ifBlank { "n/a" }, color = K.text) }
                    Meter("CPU", s.cpu)
                    Meter("RAM", s.ram)
                    s.battery?.let { Meter("Battery", it) }
                }
            }
        }

        Label("Ask the PC")
        Field(q, { q = it }, "Ask or command the PC", Modifier.fillMaxWidth(), onDone = { app.assistant.askPcOnly(q); q = "" })
        PillButton(if (busy) "Waiting" else "Send to PC", { app.assistant.askPcOnly(q); q = "" }, Modifier.fillMaxWidth(), enabled = online && !busy && q.isNotBlank())
        reply?.let { Text(it.text, color = if (it.ok) K.text else K.bad, fontSize = 17.sp, lineHeight = 24.sp) }

        Label("Stop")
        Box(
            Modifier.fillMaxWidth().heightIn(min = 64.dp).clip(RoundedCornerShape(32.dp)).background(if (online) K.bad else K.glass)
                .combinedClickable(
                    enabled = online, role = Role.Button, onClickLabel = "Stop the running task", onLongClickLabel = "Hard stop the PC",
                    onClick = { note = if (app.link.cancel()) "Stop sent." else "Not linked." },
                    onLongClick = { hardDialog = true },
                ),
            contentAlignment = Alignment.Center,
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                GlyphIcon(Glyph.Stop, if (online) K.onAccent else K.sub, 22.dp)
                Text("STOP", color = if (online) K.onAccent else K.sub, fontSize = 17.sp, letterSpacing = 3.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium)
            }
        }
        Text("Tap stops the current task. Hold for a hard stop.", color = K.sub, fontSize = 13.sp)
        if (note.isNotBlank()) Text(note, color = K.sub, fontSize = 13.sp)

        Label("PC screen")
        Glass(Modifier.fillMaxWidth().heightIn(min = 180.dp).clickable(enabled = online && !loading, role = Role.Button) {
            loading = true
            scope.launch {
                try {
                    val bytes = app.link.screen()
                    val bmp = withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(bytes, 0, bytes.size) }
                    if (bmp != null) { shot = bmp; shotMsg = "Tap to refresh" } else shotMsg = "The PC sent an unreadable image."
                } catch (e: LinkException) {
                    shotMsg = if (e.code == "screen_off") "Screen sharing is off on the PC." else (e.message ?: "Could not get the screen.")
                }
                loading = false
            }
        }.semantics { contentDescription = "PC screen. Tap to refresh." }) {
            val b = shot
            if (b != null) Image(b.asImageBitmap(), "PC screen", Modifier.fillMaxWidth(), contentScale = ContentScale.FillWidth)
            else Box(Modifier.fillMaxWidth().height(180.dp), contentAlignment = Alignment.Center) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    GlyphIcon(Glyph.Refresh, K.sub, 20.dp)
                    Text(if (loading) "Loading" else if (online) shotMsg else "Link your PC to see it", color = K.sub, fontSize = 15.sp)
                }
            }
        }

        Label("Clipboard")
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            PillButton("To PC", {
                val cm = ctx.getSystemService(ClipboardManager::class.java)
                val t = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString().orEmpty()
                if (t.isBlank()) note = "Phone clipboard is empty." else scope.launch {
                    note = try { app.link.clipSet(t.take(20000)); "Sent to the PC clipboard." } catch (e: LinkException) { e.message ?: "Failed." }
                }
            }, Modifier.weight(1f), filled = false, glyph = Glyph.Copy, enabled = online)
            PillButton("From PC", {
                scope.launch {
                    note = try {
                        val t = app.link.clipGet()
                        ctx.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("PC", t))
                        if (t.isBlank()) "PC clipboard is empty." else "Copied from the PC."
                    } catch (e: LinkException) { e.message ?: "Failed." }
                }
            }, Modifier.weight(1f), filled = false, glyph = Glyph.Paste, enabled = online)
        }
        Box(Modifier.height(16.dp))
    }

    if (hardDialog) AlertDialog(
        onDismissRequest = { hardDialog = false },
        title = { Text("Hard stop the PC?") },
        text = { Text("This latches a hard stop on the PC. The phone cannot undo it: only someone at the PC can release it.") },
        confirmButton = { TextButton({ hardDialog = false; note = if (app.link.hardStop()) "Hard stop sent." else "Not linked." }) { Text("Hard stop") } },
        dismissButton = { TextButton({ hardDialog = false }) { Text("Cancel") } },
    )
}

@Composable
private fun Meter(name: String, pct: Int) {
    val a = LocalAccent.current
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row { Text(name, color = K.sub, fontSize = 14.sp, modifier = Modifier.weight(1f)); Text("$pct%", color = K.text, fontSize = 14.sp) }
        Box(Modifier.fillMaxWidth().height(5.dp).clip(RoundedCornerShape(3.dp)).background(K.glassStrong)) {
            Box(Modifier.fillMaxWidth(pct.coerceIn(0, 100) / 100f).height(5.dp).background(a))
        }
    }
}
