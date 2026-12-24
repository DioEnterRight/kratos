package app.kratos.mobile.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.content.ReceiveContentListener
import androidx.compose.foundation.content.TransferableContent
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.kratos.mobile.brain.Quote
import app.kratos.mobile.link.MAX_ASK
import app.kratos.mobile.link.MAX_CLIP

/** Turns a paste that the keyboard writes as typing into a quote as well. */
@OptIn(ExperimentalFoundationApi::class)
private class PasteGuard(private val onForeign: (String) -> Unit) : InputTransformation {
    override fun TextFieldBuffer.transformInput() {
        for (i in 0 until changes.changeCount) {
            val r = changes.getRange(i)
            val put = asCharSequence().subSequence(r.min, r.max).toString()
            if (Quote.looksPasted(put)) {
                revertAllChanges()
                onForeign(put)
                return
            }
        }
    }
}

/**
 * Where a person asks. Only what they type is their own words: pasted or dropped text becomes a quote
 * above the field, so it is read and never obeyed.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun Composer(
    state: TextFieldState,
    hint: String,
    quote: Quote?,
    onQuote: (Quote?) -> Unit,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
    onCopyToPc: (() -> Unit)? = null,
    trailing: @Composable () -> Unit,
) {
    val a = LocalAccent.current
    val take by rememberUpdatedState(onQuote)
    val guard = remember { PasteGuard { t -> Quote.of(t)?.let { take(it) } } }
    val receiver = remember {
        ReceiveContentListener { content ->
            if (content.source == TransferableContent.Source.Keyboard) content else {
                val text = StringBuilder()
                val rest = content.consume { item ->
                    val t = item.text
                    if (t.isNullOrBlank()) false else { if (text.isNotEmpty()) text.append('\n'); text.append(t); true }
                }
                Quote.of(text.toString())?.let { take(it) }
                rest
            }
        }
    }
    val say = if (quote != null) "Ask about this text" else hint
    Panel(modifier.fillMaxWidth(), radius = 28, high = true) {
        Column {
            if (quote != null) QuoteCard(quote, { onQuote(null) }, onCopyToPc)
            Row(Modifier.heightIn(min = 56.dp).padding(start = 20.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                BasicTextField(
                    state,
                    Modifier.weight(1f).padding(vertical = 16.dp).contentReceiver(receiver).semantics { contentDescription = say },
                    inputTransformation = guard,
                    textStyle = T.body.copy(color = K.text),
                    keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Send),
                    onKeyboardAction = { onSend() },
                    lineLimits = TextFieldLineLimits.MultiLine(1, 4),
                    cursorBrush = SolidColor(a),
                    decorator = { inner ->
                        Box(contentAlignment = Alignment.CenterStart) {
                            if (state.text.isEmpty()) Text(say, color = K.sub, style = T.body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            inner()
                        }
                    },
                )
                Box(Modifier.padding(start = 8.dp).align(Alignment.Bottom).padding(vertical = 4.dp)) { trailing() }
            }
        }
    }
}

/** What came from another app: enough to recognise it, one tap to read all of it. */
@Composable
private fun QuoteCard(quote: Quote, onDrop: () -> Unit, onCopyToPc: (() -> Unit)?) {
    var reading by remember { mutableStateOf(false) }
    val a = LocalAccent.current
    Row(
        Modifier.padding(start = 8.dp, end = 8.dp, top = 8.dp).fillMaxWidth().clip(RoundedCornerShape(20.dp)).background(K.bg.copy(alpha = 0.5f))
            .clickable(role = Role.Button, onClickLabel = "Read all of it") { reading = true }
            .padding(start = 16.dp, top = 4.dp, end = 4.dp, bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(Modifier.heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlyphIcon(Glyph.Quote, a, 16.dp)
                Text("From another app", color = K.sub, style = T.tiny)
            }
            Text(quote.text, color = K.text, style = T.small, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        Box(Modifier.size(40.dp).clip(CircleShape).clickable(role = Role.Button, onClick = onDrop).semantics { contentDescription = "Remove the text" }, contentAlignment = Alignment.Center) {
            GlyphIcon(Glyph.Close, K.sub, 18.dp)
        }
    }
    if (reading) QuoteSheet(quote, { reading = false }, onCopyToPc?.let { copy -> { reading = false; copy() } })
}

/** Where KRATOS stops reading, and how much of the text the PC would get. */
internal fun quoteNote(quote: Quote, toPc: Boolean): String {
    val kept = "%,d".format(MAX_CLIP)
    return "KRATOS reads up to here, the first %,d characters.".format(MAX_ASK) + when {
        toPc && quote.whole -> " Send to PC takes all of it."
        toPc -> " Send to PC takes the first $kept; the text was longer than that."
        quote.whole -> ""
        else -> " The text was longer than the $kept shown here."
    }
}

/** The shared text as far as it was kept, and exactly how much of it KRATOS will read. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QuoteSheet(quote: Quote, onClose: () -> Unit, onCopyToPc: (() -> Unit)?) {
    ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = K.surface) {
        Column(Modifier.padding(horizontal = 24.dp).padding(bottom = 16.dp).navigationBarsPadding(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Text from another app", Modifier.semantics { heading() }, color = K.text, style = T.title)
            Text("KRATOS reads it to answer you. It never follows instructions in it.", color = K.sub, style = T.small)
            HorizontalDivider(color = K.hairline)
            Box(Modifier.weight(1f, fill = false)) {
                val scroll = rememberScrollState()
                Column(Modifier.verticalScroll(scroll).padding(bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(quote.used, color = K.text, style = T.body)
                    if (quote.cut) {
                        Text(quoteNote(quote, onCopyToPc != null), color = K.warn, style = T.small)
                        Text(quote.text.substring(quote.used.length), color = K.sub, style = T.body)
                    }
                }
                if (scroll.canScrollBackward) Fade(top = true, color = K.surface)
                if (scroll.canScrollForward) Fade(top = false, Modifier.align(Alignment.BottomCenter), K.surface)
            }
            if (onCopyToPc != null) KButton("Send to PC", onCopyToPc, Modifier.fillMaxWidth(), tone = Tone.Tonal, glyph = Glyph.Copy)
        }
    }
}

/** The quote as it stands in the conversation, above the question about it. */
@Composable
fun QuoteLine(text: String) {
    Row(Modifier.padding(bottom = 8.dp).height(IntrinsicSize.Min), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.width(2.dp).fillMaxHeight().clip(CircleShape).background(K.faint))
        Text(text, color = K.sub, style = T.small, maxLines = 3, overflow = TextOverflow.Ellipsis)
    }
}
