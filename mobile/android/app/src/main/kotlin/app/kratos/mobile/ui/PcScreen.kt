package app.kratos.mobile.ui

import android.content.ClipboardManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.view.WindowManager
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import app.kratos.mobile.KratosApp
import app.kratos.mobile.brain.sensitiveClip
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.LinkStatus
import app.kratos.mobile.link.MAX_CLIP
import app.kratos.mobile.link.PcState
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** The PC's own words for what it is doing, as a person would say them. */
fun modeWord(mode: String): String = when (mode) {
    "listening" -> "Listening"
    "thinking" -> "Thinking"
    "executing" -> "Working"
    "speaking" -> "Speaking"
    "halted" -> "Stopped"
    else -> "Ready"
}

/** Which model answers on the PC, without program names or version strings. */
fun brainName(raw: String): String {
    val b = raw.lowercase()
    return when {
        b.isBlank() -> ""
        "gemini" in b -> "Gemini"
        "claude" in b -> "Claude"
        "gpt" in b || "openai" in b -> "OpenAI"
        "ollama" in b || "local" in b || "llama" in b -> "a model on the PC"
        else -> ""
    }
}

@Composable
fun PcScreen(app: KratosApp, onLink: (String) -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptic = rememberHaptic()
    val status by app.link.status.collectAsState()
    val pc by app.link.pc.collectAsState()
    val paired by app.store.paired.collectAsState()
    val target by app.assistant.target.collectAsState()
    val reply by app.assistant.pcReply.collectAsState()
    val busy by app.assistant.pcBusy.collectAsState()
    var q by rememberSaveable { mutableStateOf("") }
    var shot by remember { mutableStateOf<Bitmap?>(null) }
    var shotError by remember { mutableStateOf("") }
    var loading by remember { mutableStateOf(false) }
    var viewing by remember { mutableStateOf(false) }
    var live by remember { mutableStateOf(false) }
    var note by remember { mutableStateOf("") }
    var stopNote by remember { mutableStateOf("") }
    var hardDialog by remember { mutableStateOf(false) }
    val online = status is LinkStatus.Online
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()

    suspend fun grab() {
        if (loading) return
        loading = true
        try {
            val bytes = app.link.screen()
            val bmp = withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(bytes, 0, bytes.size) }
            if (bmp != null) { shot = bmp; shotError = "" } else shotError = "The picture from the PC did not open. Try again."
        } catch (e: LinkException) {
            shotError = if (e.code == "screen_off") "Screen viewing is off. Turn it on at the PC, in its phone settings." else e.message.orEmpty()
        } finally {
            loading = false
        }
    }
    fun ask() {
        app.assistant.askPcOnly(q)
        q = ""
    }
    // the PC's screen stays out of screenshots, screen recordings and the recent-apps preview
    val window = LocalActivity.current?.window
    val showing = shot != null
    DisposableEffect(showing) {
        if (showing) window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        onDispose { if (showing) window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE) }
    }
    // never keep a picture of a PC this phone is no longer linked to
    LaunchedEffect(paired?.id) { shot = null; viewing = false; live = false }
    LaunchedEffect(live, viewing, online, life) {
        while (live && viewing && online && life.isAtLeast(Lifecycle.State.RESUMED)) {
            grab()
            delay(2_000)
        }
    }

    LaunchedEffect(stopNote) {
        if (stopNote.isNotEmpty()) { delay(3_000); stopNote = "" }
    }

    Column(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxWidth().weight(1f)) {
            Column(
                Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Column(Modifier.padding(top = 16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(paired?.pcName ?: "Your PC", color = K.text, style = T.screen, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
                    if (paired != null) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Dot(if (online) K.ok else if (status == LinkStatus.Connecting) K.warn else K.faint)
                            Text(if (online) "Linked" else if (status == LinkStatus.Connecting) "Linking" else "Not reachable", color = K.sub, style = T.small)
                        }
                    }
                }

                if (paired == null) {
                    Text("Pair once, then either one can help the other: ask your PC from the couch, see its screen, or let it ring this phone.", color = K.sub, style = T.body)
                    Panel(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            for ((n, step) in listOf("Open KRATOS on your PC.", "In its settings, open Phone.", "Scan the code shown there.").withIndex()) {
                                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                    Text("${n + 1}", color = LocalAccent.current, style = T.label)
                                    Text(step, color = K.text, style = T.body)
                                }
                            }
                        }
                    }
                    PairActions(onLink)
                } else if (!online) {
                    val why = (status as? LinkStatus.Offline)?.reason ?: "Looking for your PC on this network."
                    Notice(if (status == LinkStatus.Connecting) "Looking for your PC" else "Your PC is not reachable", if (status == LinkStatus.Connecting) K.warn else K.faint,
                        detail = "$why KRATOS has to be open on the PC.") {
                        KButton("Try again", { app.link.retry() }, tone = Tone.Tonal, glyph = Glyph.Refresh, enabled = status != LinkStatus.Connecting)
                    }
                } else {
                    pc?.let { s ->
                        if (s.halted) Notice("Hard stop is on", K.bad, detail = "Only someone at the PC can release it.")
                        s.pending?.let { Notice("Needs your OK on the PC", K.warn, detail = it) }
                        StatePanel(s)
                    }

                    Panel(
                        Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(20.dp))
                            .clickable(role = Role.Button) {
                                if (shot == null) scope.launch { grab() } else viewing = true
                            }
                            .semantics { contentDescription = if (shot == null) "PC screen" else "Open the PC screen full size" },
                    ) {
                        val picture = shot
                        if (picture != null) {
                            Image(picture.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                            Box(Modifier.align(Alignment.BottomEnd).padding(8.dp)) {
                                Box(Modifier.clip(CircleShape).background(K.bg.copy(alpha = 0.8f)).padding(8.dp)) { GlyphIcon(Glyph.Expand, K.text, 20.dp) }
                            }
                        } else {
                            Column(Modifier.align(Alignment.Center).padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                GlyphIcon(Glyph.Pc, K.sub, 32.dp)
                                Text(if (loading) "Fetching the screen" else "Show the PC screen", color = K.text, style = T.label)
                            }
                        }
                    }
                    if (shotError.isNotEmpty()) Text(shotError, color = K.warn, style = T.small)

                    Field(q, { q = it }, "Ask your PC", Modifier.fillMaxWidth(), action = ImeAction.Send, onDone = { ask() },
                        trailing = { RoundButton(Glyph.Send, "Send to your PC", { ask() }, filled = true, enabled = !busy && q.isNotBlank()) })
                    Row(Modifier.fillMaxWidth().bleed(20.dp).horizontalScroll(rememberScrollState()).padding(horizontal = 20.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (s in listOf("What is on my screen?", "Open Chrome", "Mute the volume")) Chip(s, { app.assistant.askPcOnly(s) }, enabled = !busy)
                    }
                    if (busy) Text("Waiting for your PC", color = K.sub, style = T.small)
                    reply?.let { Text(it.text, color = if (it.ok) K.text else K.bad, style = T.reply) }

                    Section("Clipboard") {
                        Column(Modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            KButton("Send to the PC", {
                                val cm = ctx.getSystemService(ClipboardManager::class.java)
                                val t = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(ctx)?.toString().orEmpty()
                                if (t.isBlank()) note = "This phone's clipboard is empty." else scope.launch {
                                    note = try { app.link.clipSet(t.take(MAX_CLIP)); "Copied to the PC." } catch (e: LinkException) { e.message.orEmpty() }
                                }
                            }, Modifier.fillMaxWidth(), tone = Tone.Tonal, glyph = Glyph.Copy)
                            KButton("Get from the PC", {
                                scope.launch {
                                    note = try {
                                        val t = app.link.clipGet()
                                        if (t.isBlank()) "The PC clipboard is empty." else {
                                            ctx.getSystemService(ClipboardManager::class.java).setPrimaryClip(sensitiveClip(t))
                                            "Copied to this phone."
                                        }
                                    } catch (e: LinkException) { e.message.orEmpty() }
                                }
                            }, Modifier.fillMaxWidth(), tone = Tone.Tonal, glyph = Glyph.Paste)
                        }
                        if (note.isNotEmpty()) Text(note, color = K.sub, style = T.small, modifier = Modifier.padding(bottom = 8.dp))
                    }
                    Panel(Modifier.fillMaxWidth()) {
                        Box(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) {
                            ToggleRow("Home talks to this PC", "What you say on Home runs on the PC.", target == Target.PC) {
                                app.assistant.setTarget(if (it) Target.PC else Target.PHONE)
                            }
                        }
                    }
                }
                Box(Modifier.height(24.dp))
            }
            Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(32.dp).background(Brush.verticalGradient(listOf(Color.Transparent, K.bg))))
        }

        if (online) {
            StopBar(
                note = stopNote,
                onStop = { haptic(); stopNote = if (app.link.cancel()) "Stop sent" else "Your PC is not reachable right now" },
                onHold = { haptic(); hardDialog = true },
            )
        }
    }

    val picture = shot
    if (viewing && picture != null) {
        ScreenViewer(picture, live, shotError, { live = it }, { scope.launch { grab() } }, { viewing = false; live = false })
    }
    if (hardDialog) AlertDialog(
        onDismissRequest = { hardDialog = false },
        title = { Text("Hard stop the PC?") },
        text = { Text("Everything KRATOS is doing on the PC stops and stays stopped. This phone cannot undo it. Only someone at the PC can release it.") },
        confirmButton = { TextButton({ hardDialog = false; app.link.hardStop() }) { Text("Hard stop", color = K.bad) } },
        dismissButton = { TextButton({ hardDialog = false }) { Text("Cancel") } },
    )
}

@Composable
private fun StatePanel(s: PcState) {
    Panel(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Column {
                Text(modeWord(s.mode), color = K.text, style = T.title)
                val brain = brainName(s.brain)
                if (brain.isNotEmpty()) Text("Answering with $brain", color = K.sub, style = T.small)
            }
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Stat("Processor", s.cpu, Modifier.weight(1f))
                Stat("Memory", s.ram, Modifier.weight(1f))
                s.battery?.let { Stat("Battery", it, Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun Stat(name: String, pct: Int, modifier: Modifier) {
    val a = LocalAccent.current
    Column(modifier.semantics(mergeDescendants = true) {}, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text("$pct%", color = K.text, style = T.figure, maxLines = 1)
        Box(Modifier.fillMaxWidth().height(4.dp).clip(CircleShape).background(K.highlight)) {
            Box(Modifier.fillMaxWidth(pct.coerceIn(0, 100) / 100f).height(4.dp).background(a))
        }
        Text(name, color = K.sub, style = T.tiny, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** Always within reach while linked: tap stops the task, hold asks for a hard stop. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun StopBar(note: String, onStop: () -> Unit, onHold: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp)) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 56.dp).clip(CircleShape).background(K.surfaceHigh)
                .combinedClickable(role = Role.Button, onClickLabel = "Stop the running task", onLongClickLabel = "Hard stop the PC", onClick = onStop, onLongClick = onHold)
                .padding(horizontal = 20.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GlyphIcon(Glyph.Stop, K.bad, 24.dp)
            Column {
                Text("Stop", color = K.text, style = T.label)
                Text(note.ifEmpty { "Hold for a hard stop" }, color = K.sub, style = T.tiny)
            }
        }
    }
}
