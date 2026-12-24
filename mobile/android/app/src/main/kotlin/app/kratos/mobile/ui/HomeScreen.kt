package app.kratos.mobile.ui

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import app.kratos.mobile.brain.Quote

/** How the link looks from Home. */
enum class PcLight { None, Linked, Linking, Away }

data class HomeUi(
    val orb: OrbState = OrbState.Ready,
    /** What the PC waits for; only said here when Home talks to the PC. */
    val needsOk: String? = null,
    val level: Float = 0f,
    val partial: String = "",
    val messages: List<ChatMsg> = emptyList(),
    val pc: PcLight = PcLight.None,
    val toPc: Boolean = false,
    /** Something runs that Stop would end. */
    val busy: Boolean = false,
    val quote: Quote? = null,
    val ringing: Boolean = false,
    val problem: String? = null,
    val micOff: Boolean = false,
    /** The PC is held by a hard stop, which only someone there can release. */
    val halted: Boolean = false,
)

class HomeActions(
    val mic: () -> Unit = {},
    val send: (String) -> Unit = {},
    val stop: () -> Unit = {},
    val hardStop: (() -> Unit)? = null,
    val newChat: () -> Unit = {},
    val openPc: () -> Unit = {},
    val target: (Target) -> Unit = {},
    val quote: (Quote?) -> Unit = {},
    val copyQuoteToPc: (() -> Unit)? = null,
    val stopRing: () -> Unit = {},
    val retry: () -> Unit = {},
    val appSettings: () -> Unit = {},
)

/** What the resting page offers. On a short page that also asks who answers, one line, so the core keeps its size. */
fun homeIdeas(toPc: Boolean, oneLine: Boolean): List<String> = when {
    toPc -> listOf("What is on my screen?", "Open Chrome", "Mute the volume").take(if (oneLine) 1 else 3)
    else -> listOf("Battery", "5 minute timer", "Torch on", "What can you do").take(if (oneLine) 2 else 4)
}

/** The state in a word or two. */
fun homeWord(ui: HomeUi): String = when {
    ui.needsOk != null -> NEEDS_OK
    ui.orb == OrbState.Offline && ui.pc == PcLight.Linking -> "Linking"
    else -> ui.orb.word
}

/** One line about the state, under the large core. */
fun homeHint(ui: HomeUi): String = when {
    // what to do comes first: a long command is cut off at its end
    ui.needsOk != null -> "Approve on your PC\n${ui.needsOk}"
    ui.orb == OrbState.Listening -> ui.partial.ifBlank { "Go ahead" }
    ui.orb == OrbState.Offline && ui.pc == PcLight.Linking -> "Looking for your PC"
    ui.orb == OrbState.Offline -> "Your PC is not reachable"
    ui.orb == OrbState.Stopped && ui.halted -> "Hard stop is on. Only someone at the PC can release it."
    ui.orb == OrbState.Thinking && ui.toPc -> "Asking your PC"
    ui.orb == OrbState.Ready -> "Tap the core to talk"
    else -> ""
}

@Composable
fun HomeScreen(ui: HomeUi, act: HomeActions, field: TextFieldState) {
    val haptic = rememberHaptic()
    val word = homeWord(ui)
    val hint = homeHint(ui)
    // a try takes a few seconds and they alternate with waiting: only the words change, the core stays dark
    val linking = ui.orb == OrbState.Offline && ui.pc == PcLight.Linking
    fun send(text: String) { act.send(text); field.clearText() }

    BoxWithConstraints(Modifier.fillMaxSize().statusBarsPadding()) {
        val chatting = ui.messages.isNotEmpty()
        // in a conversation, or with no room (keyboard, landscape), the core moves up into the header
        val low = maxHeight < 440.dp
        val folded = chatting || low
        // on its side the phone has no height to spare, so the choice of who answers moves into the header
        val beside = low && maxWidth > 520.dp && ui.pc != PcLight.None
        val short = beside || (folded && (maxWidth < 380.dp || LocalDensity.current.fontScale > 1.15f))
        val ideas = homeIdeas(ui.toPc, oneLine = !low && maxHeight < 560.dp && ui.pc != PcLight.None)
        val who: @Composable (Modifier) -> Unit = { Segmented(listOf("This phone", "PC"), if (ui.toPc) 1 else 0, { act.target(Target.entries[it]) }, it) }
        val seats = remember { CoreSeats() }

        Column(Modifier.fillMaxSize().onGloballyPositioned { seats.frame = it; seats.measure() }) {
            Row(Modifier.fillMaxWidth().padding(start = if (folded) 12.dp else 20.dp, end = 8.dp).heightIn(min = 56.dp), verticalAlignment = Alignment.CenterVertically) {
                if (folded) {
                    Box(Modifier.size(48.dp).onGloballyPositioned { seats.badgeAt = it; seats.measure() })
                    Column(Modifier.weight(1f).padding(start = 4.dp, end = 8.dp)) {
                        Text(word, color = K.text, style = T.title, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                        if (ui.orb == OrbState.Listening) Text(hint, color = K.sub, style = T.small, maxLines = 1, overflow = TextOverflow.StartEllipsis)
                    }
                } else {
                    Text("KRATOS", color = K.text, style = T.wordmark, modifier = Modifier.weight(1f), maxLines = 1)
                }
                if (beside) who(Modifier.width(260.dp))
                Status(ui, short, act.openPc)
                if (chatting) Box(
                    Modifier.size(48.dp).clip(CircleShape).clickable(role = Role.Button) { haptic(); act.newChat() }.semantics { contentDescription = "New chat" },
                    contentAlignment = Alignment.Center,
                ) { GlyphIcon(Glyph.NewChat, K.text, 24.dp) }
            }

            if (chatting) Conversation(ui.messages, Modifier.weight(1f))
            else Column(Modifier.weight(1f).fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                Box(Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { if (!folded) { seats.heroAt = it; seats.measure() } })
                Column(
                    Modifier.fillMaxWidth().heightIn(max = this@BoxWithConstraints.maxHeight * 0.55f).verticalScroll(rememberScrollState()).padding(horizontal = 20.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    val lower: @Composable () -> Unit = {
                        val waiting = !ui.busy && ui.orb != OrbState.Listening && ui.orb != OrbState.Stopped && ui.quote == null && ui.needsOk == null
                        if (ui.orb == OrbState.Offline) KButton("Try again", act.retry, Modifier.padding(vertical = 16.dp), tone = Tone.Tonal, glyph = Glyph.Refresh, enabled = !linking)
                        else if (waiting) Chips(ideas, { act.send(it) }, Modifier.padding(top = 20.dp, bottom = 12.dp), centred = true)
                        else Box(Modifier.size(20.dp))
                    }
                    if (folded) lower()
                    else Box {
                        // the resting page keeps its room in every state, so the core and its word stand still
                        // while everything else changes; the quote above the field already takes that room
                        if (ui.quote == null) Box(Modifier.alpha(0f).clearAndSetSemantics {}) {
                            Words(OrbState.Ready.word, " ") { Chips(ideas, {}, Modifier.padding(top = 20.dp, bottom = 12.dp), enabled = false, centred = true) }
                        }
                        Words(word, hint, lower)
                    }
                }
            }

            Column(Modifier.padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (ui.ringing) KButton("Stop ringing", act.stopRing, Modifier.fillMaxWidth(), tone = Tone.Danger, glyph = Glyph.Stop)
                // the header has room for the state word only: what stands under the large core is said here
                if (folded) when {
                    ui.needsOk != null -> Notice("Approve on your PC", K.warn, detail = ui.needsOk, detailLines = 3)
                    ui.halted -> Notice("Hard stop is on", K.bad, detail = "Only someone at the PC can release it.")
                    chatting && ui.orb == OrbState.Offline -> KButton("Try again", act.retry, Modifier.align(Alignment.CenterHorizontally), tone = Tone.Tonal, glyph = Glyph.Refresh, enabled = !linking)
                }
                if (ui.micOff) Notice("The microphone is off", K.warn, detail = if (chatting) null else "Typing still works. You can allow it in the app settings.") {
                    KButton("Open app settings", act.appSettings, tone = Tone.Tonal, glyph = Glyph.External)
                } else ui.problem?.let { Notice(it, K.warn) }
                if (ui.pc != PcLight.None && !beside) who(Modifier.fillMaxWidth())
                Composer(
                    field, "Ask anything", ui.quote, act.quote,
                    { if (!ui.busy && (field.text.isNotBlank() || ui.quote != null)) send(field.text.toString()) },
                    Modifier.padding(bottom = 8.dp), act.copyQuoteToPc,
                ) {
                    when {
                        ui.busy -> StopButton(act.stop, act.hardStop)
                        field.text.isNotBlank() || (ui.quote != null && ui.orb != OrbState.Listening) -> RoundButton(Glyph.Send, "Send", { haptic(); send(field.text.toString()) }, filled = true)
                        ui.orb == OrbState.Listening -> RoundButton(Glyph.Close, "Stop listening", { haptic(); act.mic() })
                        else -> RoundButton(Glyph.Mic, "Speak", { haptic(); act.mic() }, filled = true)
                    }
                }
            }
        }

        // one core for both places, so it travels instead of being swapped
        val move by animateFloatAsState(if (folded) 1f else 0f, tween(420, easing = FastOutSlowInEasing), label = "core")
        Box(
            Modifier.layout { measurable, constraints ->
                val from = if (seats.hero.isEmpty) seats.badge else seats.hero
                val to = if (seats.badge.isEmpty) seats.hero else seats.badge
                fun mix(a: Float, b: Float) = a + (b - a) * move
                val side = mix(minOf(from.width, from.height, 460.dp.toPx()), minOf(to.width, to.height)).toInt().coerceAtLeast(0)
                val placed = measurable.measure(Constraints.fixed(side, side))
                layout(constraints.maxWidth, constraints.maxHeight) {
                    placed.place((mix(from.center.x, to.center.x) - side / 2f).toInt(), (mix(from.center.y, to.center.y) - side / 2f).toInt())
                }
            }
                .clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Button) {
                    haptic()
                    when { ui.busy -> act.stop(); ui.orb == OrbState.Offline -> act.retry(); else -> act.mic() }
                }
                .semantics { contentDescription = "KRATOS core, $word" },
        ) { Orb(ui.orb, LocalAccent.current, level = ui.level) }
    }
}

/** Under the large core: the state, one line about it, and what can be done now. */
@Composable
private fun Words(word: String, hint: String, lower: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(word, color = K.text, style = T.state, textAlign = TextAlign.Center, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
        // the line keeps its place when it is empty, so the word does not jump
        Text(hint, color = K.sub, style = T.body, textAlign = TextAlign.Center, minLines = 1, maxLines = 4, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 4.dp))
        lower()
    }
}

/** The two places of the core, large and in the header, measured in the page that holds them. */
private class CoreSeats {
    var frame: LayoutCoordinates? = null
    var heroAt: LayoutCoordinates? = null
    var badgeAt: LayoutCoordinates? = null
    var hero by mutableStateOf(Rect.Zero)
        private set
    var badge by mutableStateOf(Rect.Zero)
        private set

    /** Called by whichever part was placed last, in any order. */
    fun measure() {
        val f = frame?.takeIf { it.isAttached } ?: return
        heroAt?.takeIf { it.isAttached }?.let { hero = f.localBoundingBoxOf(it, clipBounds = false) }
        badgeAt?.takeIf { it.isAttached }?.let { badge = f.localBoundingBoxOf(it, clipBounds = false) }
    }
}

@Composable
private fun Status(ui: HomeUi, short: Boolean, onOpen: () -> Unit) {
    val (dot, text) = when (ui.pc) {
        PcLight.None -> K.faint to "This phone only"
        PcLight.Linked -> K.ok to "PC linked"
        PcLight.Linking -> K.warn to "Linking"
        PcLight.Away -> K.faint to "PC offline"
    }
    if (short) {
        // no room for the words: the sign of a PC with its light, and nothing when there is no PC to speak of
        if (ui.pc != PcLight.None) Box(
            Modifier.size(48.dp).clip(CircleShape).clickable(role = Role.Button, onClickLabel = "Open the PC screen", onClick = onOpen).semantics { contentDescription = text },
            contentAlignment = Alignment.Center,
        ) {
            GlyphIcon(Glyph.Pc, if (ui.pc == PcLight.Linked) K.text else K.sub, 24.dp)
            // on the corner of the sign, cut out of it by a ring of the background
            Box(Modifier.align(Alignment.TopEnd).padding(top = 11.dp, end = 8.dp).background(K.bg, CircleShape).padding(2.dp)) { Dot(dot) }
        }
        return
    }
    Row(
        Modifier.heightIn(min = 48.dp).clip(CircleShape).clickable(role = Role.Button, onClickLabel = "Open the PC screen", onClick = onOpen)
            .semantics(mergeDescendants = true) {}.padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Dot(dot)
        Text(text, color = K.sub, style = T.small, maxLines = 1)
    }
}

/** Each question goes to the top with its answer below it, so a long answer is read from its start. */
@Composable
private fun Conversation(messages: List<ChatMsg>, modifier: Modifier) {
    val list = rememberLazyListState()
    val all = turns(messages)
    LaunchedEffect(all.last().first().id) { list.animateScrollToItem(all.lastIndex) }
    BoxWithConstraints(modifier.fillMaxWidth()) {
        val room = maxHeight
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(horizontal = 20.dp)) {
            items(all, key = { it.first().id }) { turn ->
                Column(
                    Modifier.fillMaxWidth().heightIn(min = if (turn === all.last()) room else 0.dp).padding(top = 16.dp, bottom = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) { for (m in turn) Message(m) }
            }
        }
        Fade(top = true)
        Fade(top = false, Modifier.align(Alignment.BottomCenter))
    }
}

/** You dim and to the right, KRATOS bright and to the left. Hold to copy. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Message(m: ChatMsg) {
    val ctx = LocalContext.current
    val haptic = rememberHaptic()
    val copy = Modifier.combinedClickable(remember { MutableInteractionSource() }, indication = null, onLongClickLabel = "Copy", onClick = {}, onLongClick = {
        haptic()
        ctx.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("KRATOS", m.text))
    })
    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (m.fromUser) Arrangement.End else Arrangement.Start) {
        if (m.fromUser) {
            Panel(Modifier.widthIn(max = 300.dp).padding(start = 24.dp), radius = 20) {
                Column(copy.padding(horizontal = 16.dp, vertical = 10.dp)) {
                    m.quote?.let { QuoteLine(it) }
                    Text(m.text, color = K.sub, style = T.body)
                }
            }
        } else {
            Row(copy.widthIn(max = 600.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                // it did not work: a sign, not a wall of red
                if (m.error) Box(Modifier.padding(top = 10.dp)) { Dot(K.warn) }
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(m.text, color = K.text, style = T.reply)
                    if (m.note != null) Text(m.note, color = K.sub, style = T.small)
                }
            }
        }
    }
}
