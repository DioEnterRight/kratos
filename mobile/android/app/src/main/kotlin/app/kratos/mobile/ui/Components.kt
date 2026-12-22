package app.kratos.mobile.ui

import android.view.HapticFeedbackConstants
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** A short tick under the finger: mic, stop, pairing. */
@Composable
fun rememberHaptic(): () -> Unit {
    val view = LocalView.current
    return remember(view) { { view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY); Unit } }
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

/** Pill text field with an optional control inside its right end. */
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

@Composable
fun Segmented(options: List<String>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    Panel(modifier, radius = 28) {
        Row(Modifier.padding(4.dp)) {
            options.forEachIndexed { i, o ->
                val on = i == selected
                Box(
                    Modifier.weight(1f).heightIn(min = 48.dp).clip(CircleShape)
                        .background(if (on) K.highlight else Color.Transparent)
                        .selectable(on, role = Role.RadioButton) { onSelect(i) },
                    contentAlignment = Alignment.Center,
                ) { Text(o, color = if (on) K.text else K.sub, style = T.label, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            }
        }
    }
}

@Composable
fun Dot(color: Color) = Box(Modifier.size(8.dp).clip(CircleShape).background(color))

/** Something that needs attention: a coloured dot, what happened, what to do. */
@Composable
fun Notice(title: String, color: Color, modifier: Modifier = Modifier, detail: String? = null, content: (@Composable ColumnScope.() -> Unit)? = null) {
    Panel(modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                Dot(color)
                Text(title, color = K.text, style = T.label)
            }
            if (detail != null) Text(detail, color = K.sub, style = T.small)
            content?.invoke(this)
        }
    }
}

/** Draws wider than its column by [side] on each side, so a scrolling row can run to the screen edges. */
fun Modifier.bleed(side: Dp): Modifier = layout { measurable, constraints ->
    val px = side.roundToPx()
    val wide = constraints.maxWidth + px * 2
    val placed = measurable.measure(constraints.copy(minWidth = wide, maxWidth = wide))
    layout(constraints.maxWidth, placed.height) { placed.place(-px, 0) }
}
