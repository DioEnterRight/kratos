package app.kratos.mobile.ui

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import app.kratos.mobile.KratosApp
import app.kratos.mobile.link.LinkStatus

@Composable
fun HomeScreen(app: KratosApp, onOpenPc: () -> Unit) {
    val ctx = LocalContext.current
    val act = LocalActivity.current
    val haptic = rememberHaptic()
    val a = app.assistant
    val msgs by a.messages.collectAsState()
    val target by a.target.collectAsState()
    val thinking by a.thinking.collectAsState()
    val listening by a.listening.collectAsState()
    val partial by a.partial.collectAsState()
    val level by a.level.collectAsState()
    val problem by a.problem.collectAsState()
    val talk by a.talkRequest.collectAsState()
    val speaking by app.speaker.speaking.collectAsState()
    val beat by app.speaker.beat.collectAsState()
    val link by app.link.status.collectAsState()
    val paired by app.store.paired.collectAsState()
    val ringing by app.device.ringing.collectAsState()
    var text by rememberSaveable { mutableStateOf("") }
    var micDenied by remember { mutableStateOf(false) }
    var rationale by remember { mutableStateOf(false) }

    val toPc = paired != null && target == Target.PC
    val orb = when {
        listening -> OrbState.Listening
        thinking -> OrbState.Thinking
        speaking -> OrbState.Speaking
        else -> OrbState.Idle
    }
    val word = when (orb) {
        OrbState.Listening -> "Listening"
        OrbState.Thinking -> if (toPc) "Asking your PC" else "Thinking"
        OrbState.Speaking -> "Speaking"
        OrbState.Idle -> "Ready"
    }
    val perm = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        micDenied = !ok
        if (ok) a.startVoice()
    }
    fun onMic() {
        haptic()
        if (listening) { a.stopVoice(); return }
        when {
            ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED -> {
                micDenied = false
                a.startVoice()
            }
            act != null && ActivityCompat.shouldShowRequestPermissionRationale(act, Manifest.permission.RECORD_AUDIO) -> rationale = true
            else -> perm.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    fun send() {
        a.submit(text, if (toPc) Target.PC else Target.PHONE)
        text = ""
    }
    LaunchedEffect(talk) {
        if (talk) {
            a.talkRequest.value = false
            if (!listening) onMic()
        }
    }
    val hint = when {
        orb == OrbState.Listening -> partial.ifBlank { "Go ahead" }
        orb == OrbState.Speaking -> "Tap the core to stop"
        orb == OrbState.Thinking -> ""
        msgs.isEmpty() -> "Tap the core to talk, or type below."
        else -> ""
    }
    val tapCore = {
        when (orb) {
            OrbState.Speaking -> app.speaker.stop()
            OrbState.Thinking -> a.stop()
            else -> onMic()
        }
    }

    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("KRATOS", color = K.text, style = T.wordmark, modifier = Modifier.weight(1f), maxLines = 1)
            val (dot, status) = when {
                paired == null -> K.faint to "This phone only"
                link is LinkStatus.Online -> K.ok to "PC linked"
                link == LinkStatus.Connecting -> K.warn to "Linking"
                else -> K.faint to "PC offline"
            }
            Row(
                Modifier.heightIn(min = 48.dp).clip(CircleShape).clickable(role = Role.Button, onClickLabel = "Open the PC screen", onClick = onOpenPc)
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Dot(dot)
                Text(status, color = K.sub, style = T.small, maxLines = 1)
            }
            if (msgs.isNotEmpty()) RoundButton(Glyph.Close, "Clear the conversation", { a.clear() })
        }

        BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).bleed(20.dp).clipToBounds()) {
            val room = maxHeight
            val small = room < 360.dp
            Column(Modifier.fillMaxSize().padding(horizontal = 20.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                val coreArea = Modifier.fillMaxWidth()
                    .let { if (msgs.isEmpty()) it.weight(1f) else it.height((room * 0.34f).coerceIn(64.dp, 220.dp)) }
                Box(
                    coreArea
                        .clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Button, onClick = tapCore)
                        .semantics { contentDescription = "KRATOS core, $word" },
                ) {
                    Orb(orb, LocalAccent.current, level = if (listening) level else if (speaking) beat else 0f)
                }
                Text(word, color = K.text, style = if (msgs.isEmpty() && !small) T.state else T.title, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                if (hint.isNotEmpty() && !(small && msgs.isNotEmpty())) {
                    Text(hint, color = K.sub, style = T.small, textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 4.dp))
                }
                if (msgs.isEmpty()) {
                    val ideas = if (toPc) listOf("What is on my screen?", "Open Chrome", "Mute the volume")
                    else listOf("Battery", "5 minute timer", "Torch on", "What can you do")
                    Row(
                        Modifier.fillMaxWidth().bleed(20.dp).horizontalScroll(rememberScrollState()).padding(start = 20.dp, end = 20.dp, top = 16.dp, bottom = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        for (s in ideas) Chip(s, { a.submit(s, if (toPc) Target.PC else Target.PHONE) })
                    }
                } else {
                    val list = rememberLazyListState()
                    LaunchedEffect(msgs.lastOrNull()?.id) { list.animateScrollToItem(0) }
                    LazyColumn(Modifier.fillMaxWidth().weight(1f).padding(top = 12.dp), state = list, reverseLayout = true, verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.Top)) {
                        items(msgs.asReversed(), key = { it.id }) { m -> Message(m) }
                    }
                }
            }
        }

        if (ringing) KButton("Stop ringing", { app.device.stopRing() }, Modifier.fillMaxWidth().padding(top = 8.dp), tone = Tone.Danger, glyph = Glyph.Stop)
        problem?.let { Notice(it, K.warn, Modifier.padding(top = 8.dp)) }
        if (micDenied) {
            Notice("The microphone is off", K.warn, Modifier.padding(top = 8.dp), detail = "Typing still works. You can allow it in the app settings.") {
                KButton("Open app settings", {
                    ctx.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", ctx.packageName, null)))
                }, tone = Tone.Tonal)
            }
        }
        if (paired != null) {
            Segmented(listOf("This phone", "PC"), target.ordinal, { a.setTarget(Target.entries[it]) }, Modifier.fillMaxWidth().padding(top = 8.dp))
        }
        Field(
            text, { text = it }, if (toPc) "Ask your PC" else "Ask or command",
            Modifier.fillMaxWidth().padding(vertical = 8.dp),
            action = ImeAction.Send, onDone = { send() },
        ) {
            when {
                thinking -> RoundButton(Glyph.Stop, "Stop", { haptic(); a.stop() }, filled = true)
                text.isNotBlank() -> RoundButton(Glyph.Send, "Send", { send() }, filled = true)
                else -> RoundButton(Glyph.Mic, if (listening) "Stop listening" else "Speak", { onMic() }, filled = true)
            }
        }
    }

    if (rationale) AlertDialog(
        onDismissRequest = { rationale = false },
        title = { Text("Use the microphone?") },
        text = { Text("KRATOS listens only while a voice request is open, to turn your words into a command. It does not keep recordings.") },
        confirmButton = { TextButton({ rationale = false; perm.launch(Manifest.permission.RECORD_AUDIO) }) { Text("Continue") } },
        dismissButton = { TextButton({ rationale = false }) { Text("Not now") } },
    )
}

/** You dim and to the right, KRATOS bright and to the left. Hold to copy. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Message(m: ChatMsg) {
    val ctx = LocalContext.current
    val haptic = rememberHaptic()
    val copy = Modifier.combinedClickable(onClickLabel = null, onLongClickLabel = "Copy", onClick = {}, onLongClick = {
        haptic()
        ctx.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("KRATOS", m.text))
    })
    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (m.fromUser) Arrangement.End else Arrangement.Start) {
        if (m.fromUser) {
            Panel(Modifier.widthIn(max = 280.dp), radius = 20, high = true) {
                Text(m.text, color = K.sub, style = T.body, modifier = copy.padding(horizontal = 16.dp, vertical = 10.dp))
            }
        } else {
            Text(m.text, color = if (m.error) K.bad else K.text, style = T.reply, modifier = copy.widthIn(max = 560.dp).padding(end = 24.dp))
        }
    }
}
