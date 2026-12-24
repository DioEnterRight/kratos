package app.kratos.mobile.ui

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.kratos.mobile.brain.Quote
import app.kratos.mobile.link.PcState
import app.kratos.mobile.link.Reply

data class PcUi(
    /** Null: no PC is paired. */
    val name: String? = null,
    val light: PcLight = PcLight.None,
    /** Why the link is down, in a sentence. */
    val why: String = "",
    val state: PcState? = null,
    val shot: Bitmap? = null,
    val shotLoading: Boolean = false,
    val shotError: String = "",
    val reply: Reply? = null,
    val asking: Boolean = false,
    val quote: Quote? = null,
    val clipNote: String = "",
)

class PcActions(
    val pair: (String) -> Unit = {},
    val retry: () -> Unit = {},
    val ask: (String) -> Unit = {},
    val quote: (Quote?) -> Unit = {},
    val screen: () -> Unit = {},
    val clipSend: () -> Unit = {},
    val clipFetch: () -> Unit = {},
)

@Composable
fun PcScreen(ui: PcUi, act: PcActions, field: TextFieldState, scroll: ScrollState = rememberScrollState()) {
    if (ui.name == null) return Unpaired(act, scroll)
    val s = ui.state
    val linked = ui.light == PcLight.Linked
    Page(ui.name, scroll, sub = {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
            val (dot, text) = when {
                linked && s?.pending != null -> K.warn to NEEDS_OK
                linked && s != null && orbOf(s) == OrbState.Stopped -> K.bad to "Stopped"
                linked -> K.ok to (s?.let { orbOf(it).word } ?: "Linked")
                ui.light == PcLight.Linking -> K.warn to "Linking"
                else -> K.faint to "Not reachable"
            }
            Dot(dot)
            Text(text, color = K.sub, style = T.body)
        }
    }) {
        if (!linked) {
            val linking = ui.light == PcLight.Linking
            Notice(if (linking) "Looking for your PC" else "The link to your PC is down", if (linking) K.warn else K.faint, detail = "${ui.why} KRATOS has to be open on the PC, on the same network.".trim()) {
                KButton("Try again", act.retry, tone = Tone.Tonal, glyph = Glyph.Refresh, enabled = !linking)
            }
            Text("Everything on Home still works on this phone.", color = K.sub, style = T.small)
            return@Page
        }
        // what needs the person comes before everything else, at every text size
        s?.pending?.let { Notice(NEEDS_OK, K.warn, detail = it) { Text("Approve on your PC", color = K.text, style = T.body) } }
        if (s?.halted == true) Notice("Hard stop is on", K.bad, detail = "Nothing runs until someone at the PC releases it.")
        if (s != null) Stats(s)

        ScreenCard(ui, act)

        Composer(
            field, "Ask your PC anything", ui.quote, act.quote,
            { if (!ui.asking && (field.text.isNotBlank() || ui.quote != null)) { act.ask(field.text.toString()); field.clearText() } },
        ) {
            RoundButton(Glyph.Send, "Send to your PC", { act.ask(field.text.toString()); field.clearText() }, filled = true, enabled = !ui.asking && (field.text.isNotBlank() || ui.quote != null))
        }
        if (ui.asking) Text("Waiting for your PC", color = K.sub, style = T.body, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        else if (ui.reply != null) Row(horizontalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
            if (!ui.reply.ok) Box(Modifier.padding(top = 10.dp)) { Dot(K.warn) }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(ui.reply.text, color = K.text, style = T.reply)
                // such as "Answered on this phone": on this screen everyone would think it was the PC
                if (ui.reply.note != null) Text(ui.reply.note, color = K.sub, style = T.small)
            }
        } else if (s?.halted != true && ui.quote == null) Chips(listOf("What is on my screen?", "Open Chrome", "Mute the volume"), act.ask)

        Section("Clipboard") {
            LinkRow("Send to PC", act.clipSend, glyph = Glyph.Copy)
            HorizontalDivider(color = K.hairline)
            LinkRow("Get from PC", act.clipFetch, glyph = Glyph.Paste)
            if (ui.clipNote.isNotEmpty()) Text(ui.clipNote, color = K.sub, style = T.small, modifier = Modifier.padding(bottom = 8.dp).semantics { liveRegion = LiveRegionMode.Polite })
        }
    }
}

@Composable
private fun Unpaired(act: PcActions, scroll: ScrollState) = Page("Your PC", scroll) {
    Text("KRATOS works on this phone without a PC. Pair one to give it tasks from here, see its screen and share the clipboard.", color = K.sub, style = T.body)
    Steps()
    PairActions(act.pair)
}

@Composable
private fun Steps() {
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
}

/** Reached from Settings while a PC is paired. The old link stays until a new one is confirmed. */
@Composable
fun PairAnother(current: String, onLink: (String) -> Unit, onBack: () -> Unit) = Page("Pair a different PC") {
    Text("This phone stays paired with $current until the new PC is confirmed.", color = K.sub, style = T.body)
    Steps()
    PairActions(onLink)
    KButton("Keep $current", onBack, Modifier.fillMaxWidth(), tone = Tone.Tonal)
}

/** One short row until there is a picture; then the picture. */
@Composable
private fun ScreenCard(ui: PcUi, act: PcActions) {
    val off = ui.state?.screen == false
    if (ui.shot != null && !off) {
        Panel(Modifier.fillMaxWidth().aspectRatio(16f / 9f).clickable(role = Role.Button, onClick = act.screen).semantics { contentDescription = "Open the PC screen full size" }) {
            Image(ui.shot.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            Box(Modifier.align(Alignment.BottomEnd).padding(8.dp).clip(CircleShape).background(K.bg.copy(alpha = 0.8f)).padding(8.dp)) { GlyphIcon(Glyph.Expand, K.text, 20.dp) }
        }
    } else {
        Panel(Modifier.fillMaxWidth()) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 64.dp).clickable(enabled = !off && !ui.shotLoading, role = Role.Button, onClick = act.screen).padding(horizontal = 16.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                GlyphIcon(Glyph.Pc, if (off) K.faint else LocalAccent.current, 24.dp)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(if (ui.shotLoading) "Fetching the screen" else "Show the PC screen", color = if (off) K.sub else K.text, style = T.body)
                    if (off) Text("Screen viewing is off. Allow it on the PC, in Settings, Phone.", color = K.sub, style = T.small)
                }
                if (!off) GlyphIcon(Glyph.Next, K.sub, 20.dp)
            }
        }
    }
    if (ui.shotError.isNotEmpty()) Text(ui.shotError, color = K.warn, style = T.small)
}

@Composable
private fun Stats(s: PcState) {
    Panel(Modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Stat("CPU", s.cpu, Modifier.weight(1f))
            Stat("Memory", s.ram, Modifier.weight(1f))
            s.battery?.let { Stat("Battery", it, Modifier.weight(1f)) }
        }
    }
}

@Composable
private fun Stat(name: String, pct: Int, modifier: Modifier) {
    val a = LocalAccent.current
    Column(modifier.semantics(mergeDescendants = true) {}, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(name, color = K.sub, style = T.tiny, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text("$pct%", color = K.text, style = T.figure, maxLines = 1)
        Box(Modifier.fillMaxWidth().height(3.dp).clip(CircleShape).background(K.highlight)) {
            Box(Modifier.fillMaxWidth(pct.coerceIn(0, 100) / 100f).height(3.dp).clip(CircleShape).background(a))
        }
    }
}
