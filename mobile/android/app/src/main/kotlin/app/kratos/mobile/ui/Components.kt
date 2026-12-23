package app.kratos.mobile.ui

import android.view.HapticFeedbackConstants
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp


/** A short tick under the finger: mic, stop, pairing. */
@Composable
fun rememberHaptic(): () -> Boolean {
    val view = LocalView.current
    return remember(view) { { view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY) } }
}

private val edge = Brush.verticalGradient(listOf(K.highlight, K.hairline))

/** Dark neutral glass: flat fill, a lit top edge, nothing that glows. */
@Composable
fun Panel(modifier: Modifier = Modifier, radius: Int = 20, high: Boolean = false, content: @Composable BoxScope.() -> Unit) {
    val shape = RoundedCornerShape(radius.dp)
    Box(modifier.clip(shape).background(if (high) K.surfaceHigh else K.surface).border(1.dp, edge, shape), content = content)
}

/** A titled group of rows. */
@Composable
fun Section(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(title, Modifier.semantics { heading() }, color = K.sub, style = T.tiny)
        Panel(Modifier.fillMaxWidth()) { Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), content = content) }
    }
}

enum class Tone { Primary, Tonal, Danger, Plain }

@Composable
fun KButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    tone: Tone = Tone.Primary,
    glyph: Glyph? = null,
    enabled: Boolean = true,
) {
    val a = LocalAccent.current
    val fill = when {
        !enabled -> K.surfaceHigh
        tone == Tone.Primary -> a
        tone == Tone.Danger -> K.bad
        tone == Tone.Tonal -> K.surfaceHigh
        else -> Color.Transparent
    }
    val ink = when {
        !enabled -> K.faint
        tone == Tone.Primary || tone == Tone.Danger -> K.onAccent
        else -> K.text
    }
    Row(
        modifier.heightIn(min = 48.dp).clip(CircleShape).background(fill)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 20.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (glyph != null) GlyphIcon(glyph, ink, 20.dp)
        Text(text, color = ink, style = T.label, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun RoundButton(glyph: Glyph, description: String, onClick: () -> Unit, modifier: Modifier = Modifier, filled: Boolean = false, enabled: Boolean = true) {
    val a = LocalAccent.current
    Box(
        modifier.size(48.dp).clip(CircleShape).background(if (filled && enabled) a else K.surfaceHigh)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick).semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) { GlyphIcon(glyph, if (!enabled) K.faint else if (filled) K.onAccent else K.text, 22.dp) }
}

@Composable
fun Chip(text: String, onClick: () -> Unit, enabled: Boolean = true) {
    Box(
        Modifier.heightIn(min = 48.dp).clip(CircleShape).clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Panel(radius = 20) { Text(text, Modifier.padding(horizontal = 16.dp, vertical = 10.dp), color = if (enabled) K.text else K.faint, style = T.small) }
    }
}

/** Pill text field for keys and links, with an optional control inside its right end. Questions use [Composer]. */
@Composable
fun Field(
    value: String,
    onChange: (String) -> Unit,
    hint: String,
    modifier: Modifier = Modifier,
    secret: Boolean = false,
    action: ImeAction = ImeAction.Default,
    onDone: () -> Unit = {},
    trailing: (@Composable () -> Unit)? = null,
) {
    val a = LocalAccent.current
    Panel(modifier.heightIn(min = 56.dp), radius = 28, high = true) {
        Row(Modifier.heightIn(min = 56.dp).padding(start = 20.dp, end = if (trailing == null) 20.dp else 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f).padding(vertical = 14.dp), contentAlignment = Alignment.CenterStart) {
                if (value.isEmpty()) Text(hint, color = K.sub, style = T.body, maxLines = 1, overflow = TextOverflow.Ellipsis)
                BasicTextField(
                    value, onChange, Modifier.fillMaxWidth().semantics { contentDescription = hint },
                    textStyle = T.body.copy(color = K.text),
                    cursorBrush = SolidColor(a), singleLine = true,
                    visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
                    keyboardOptions = KeyboardOptions(
                        capitalization = if (secret) KeyboardCapitalization.None else KeyboardCapitalization.Sentences,
                        keyboardType = if (secret) KeyboardType.Password else KeyboardType.Text,
                        imeAction = action,
                    ),
                    keyboardActions = KeyboardActions(onSend = { onDone() }, onDone = { onDone() }, onGo = { onDone() }),
                )
            }
            trailing?.invoke()
        }
    }
}

@Composable
fun ToggleRow(title: String, sub: String? = null, checked: Boolean, onChange: (Boolean) -> Unit) {
    val a = LocalAccent.current
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).toggleable(checked, role = Role.Switch, onValueChange = onChange).padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, color = K.text, style = T.body)
            if (sub != null) Text(sub, color = K.sub, style = T.small)
        }
        Switch(
            checked, null,
            colors = SwitchDefaults.colors(
                checkedTrackColor = a, checkedThumbColor = K.onAccent, checkedBorderColor = a,
                uncheckedTrackColor = K.surfaceHigh, uncheckedThumbColor = K.sub, uncheckedBorderColor = K.faint,
            ),
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Segmented(options: List<String>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    val a = LocalAccent.current
    SingleChoiceSegmentedButtonRow(modifier) {
        options.forEachIndexed { i, o ->
            SegmentedButton(
                selected = i == selected, onClick = { onSelect(i) },
                shape = SegmentedButtonDefaults.itemShape(i, options.size),
                modifier = Modifier.heightIn(min = 48.dp),
                colors = SegmentedButtonDefaults.colors(
                    activeContainerColor = a.copy(alpha = 0.16f), activeContentColor = K.text, activeBorderColor = K.faint,
                    inactiveContainerColor = Color.Transparent, inactiveContentColor = K.sub, inactiveBorderColor = K.faint,
                ),
            ) { Text(o, style = T.label, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
    }
}

@Composable
fun Dot(color: Color) = Box(Modifier.size(8.dp).clip(CircleShape).background(color))

/** Something that needs attention: a coloured dot, what happened, what to do. */
@Composable
fun Notice(title: String, color: Color, modifier: Modifier = Modifier, detail: String? = null, detailLines: Int = Int.MAX_VALUE, content: (@Composable ColumnScope.() -> Unit)? = null) {
    Panel(modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                // beside the first line, however many there are
                Box(Modifier.height(with(LocalDensity.current) { T.label.lineHeight.toDp() }), contentAlignment = Alignment.Center) { Dot(color) }
                Text(title, color = K.text, style = T.label)
            }
            if (detail != null) Text(detail, color = K.sub, style = T.small, maxLines = detailLines, overflow = TextOverflow.Ellipsis)
            content?.invoke(this)
        }
    }
}

/** Suggestions. They wrap onto as many lines as they need and are never cut. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Chips(ideas: List<String>, onPick: (String) -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, centred: Boolean = false) {
    FlowRow(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, if (centred) Alignment.CenterHorizontally else Alignment.Start)) {
        for (s in ideas) Chip(s, { onPick(s) }, enabled)
    }
}

/** A row that leads somewhere: what it is, what it is set to, and where the tap goes. */
@Composable
fun LinkRow(title: String, onClick: () -> Unit, sub: String? = null, value: String? = null, valueColor: Color = K.sub, glyph: Glyph? = Glyph.Next, color: Color = K.text, state: String? = null) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(role = Role.Button, onClick = onClick)
            .semantics { if (state != null) stateDescription = state }.padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, color = color, style = T.body)
            if (sub != null) Text(sub, color = K.sub, style = T.small)
        }
        if (value != null) Text(value, color = valueColor, style = T.small)
        if (glyph != null) GlyphIcon(glyph, K.sub, 20.dp)
    }
}

/**
 * Stop: quiet surface, red sign, plain word. A tap ends the task; holding asks for the hard stop.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun StopButton(onStop: () -> Unit, onHold: (() -> Unit)?, modifier: Modifier = Modifier, hint: String? = null) {
    val haptic = rememberHaptic()
    Row(
        modifier.heightIn(min = 48.dp).clip(CircleShape).background(K.raised)
            .combinedClickable(
                role = Role.Button, onClickLabel = "Stop what is running", onLongClickLabel = if (onHold != null) "Hard stop the PC" else null,
                onClick = { haptic(); onStop() }, onLongClick = onHold?.let { hold -> { haptic(); hold() } },
            )
            .padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        GlyphIcon(Glyph.Stop, K.bad, 22.dp)
        Text("Stop", color = K.text, style = T.label, maxLines = 1)
        if (hint != null) Text(hint, color = K.sub, style = T.small, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** A page with a large title that folds into the app bar once it scrolls away. Nothing is cut at either edge. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Page(title: String, scroll: ScrollState = rememberScrollState(), sub: (@Composable () -> Unit)? = null, content: @Composable ColumnScope.() -> Unit) {
    var titleEnd by remember { mutableIntStateOf(Int.MAX_VALUE) }
    val folded by remember { derivedStateOf { scroll.value > titleEnd } }
    Box(Modifier.fillMaxSize()) {
        Column(
            Modifier.fillMaxSize().verticalScroll(scroll).statusBarsPadding().padding(start = 20.dp, end = 20.dp, bottom = 40.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column(Modifier.onSizeChanged { titleEnd = it.height }.padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, Modifier.semantics { heading() }, color = K.text, style = T.screen, maxLines = 3, overflow = TextOverflow.Ellipsis)
                sub?.invoke()
            }
            content()
        }
        Column(Modifier.align(Alignment.TopCenter)) {
            Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).background(K.bg))
            Fade(top = true)
        }
        AnimatedVisibility(folded, enter = fadeIn(tween(160)), exit = fadeOut(tween(120))) {
            Column {
                TopAppBar(title = { Text(title, Modifier.padding(start = 4.dp), style = T.title, maxLines = 1, overflow = TextOverflow.Ellipsis) }, colors = TopAppBarDefaults.topAppBarColors(containerColor = K.bg, titleContentColor = K.text))
                Fade(top = true)
            }
        }
        Fade(top = false, Modifier.align(Alignment.BottomCenter))
    }
}

/** Lets scrolled content run out softly under a bar. */
@Composable
fun Fade(top: Boolean, modifier: Modifier = Modifier, color: Color = K.bg) {
    val stops = listOf(color, color.copy(alpha = 0f))
    Box(modifier.fillMaxWidth().height(if (top) 16.dp else 32.dp).background(Brush.verticalGradient(if (top) stops else stops.reversed())))
}
