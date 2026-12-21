package app.kratos.mobile.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

@Composable
fun Label(text: String, modifier: Modifier = Modifier) =
    Text(text.uppercase(), modifier, color = K.sub, style = androidx.compose.material3.MaterialTheme.typography.labelSmall)

@Composable
fun PillButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, filled: Boolean = true, glyph: Glyph? = null, enabled: Boolean = true) {
    val a = LocalAccent.current
    val shape = RoundedCornerShape(26.dp)
    Row(
        modifier.heightIn(min = 52.dp).clip(shape)
            .background(if (!enabled) K.glass else if (filled) a else K.glass)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 20.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val c = if (!enabled) K.sub else if (filled) K.onAccent else K.text
        if (glyph != null) GlyphIcon(glyph, c, 20.dp)
        Text(text, color = c, style = androidx.compose.material3.MaterialTheme.typography.labelLarge)
    }
}

@Composable
fun RoundGlyphButton(glyph: Glyph, description: String, onClick: () -> Unit, filled: Boolean = true, size: Int = 56, modifier: Modifier = Modifier) {
    val a = LocalAccent.current
    Box(
        modifier.size(size.dp).clip(CircleShape).background(if (filled) a else K.glassStrong)
            .clickable(role = Role.Button, onClick = onClick).semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) { GlyphIcon(glyph, if (filled) K.onAccent else K.text, (size * 0.42f).dp) }
}

@Composable
fun Field(value: String, onChange: (String) -> Unit, hint: String, modifier: Modifier = Modifier, secret: Boolean = false, singleLine: Boolean = true, onDone: (() -> Unit)? = null) {
    val a = LocalAccent.current
    Glass(modifier.heightIn(min = 52.dp), radius = 26) {
        Box(Modifier.padding(horizontal = 18.dp, vertical = 14.dp), contentAlignment = Alignment.CenterStart) {
            if (value.isEmpty()) Text(hint, color = K.sub, fontSize = 16.sp)
            BasicTextField(
                value, onChange, Modifier.fillMaxWidth().semantics { contentDescription = hint },
                textStyle = TextStyle(color = K.text, fontSize = 16.sp),
                cursorBrush = SolidColor(a), singleLine = singleLine,
                visualTransformation = if (secret) PasswordVisualTransformation() else VisualTransformation.None,
                keyboardOptions = KeyboardOptions(imeAction = androidx.compose.ui.text.input.ImeAction.Send.takeIf { onDone != null } ?: androidx.compose.ui.text.input.ImeAction.Default),
                keyboardActions = androidx.compose.foundation.text.KeyboardActions(onSend = { onDone?.invoke() }),
            )
        }
    }
}

@Composable
fun ToggleRow(title: String, sub: String? = null, checked: Boolean, onChange: (Boolean) -> Unit) {
    val a = LocalAccent.current
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(role = Role.Switch) { onChange(!checked) }.padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = K.text, fontSize = 16.sp)
            if (sub != null) Text(sub, color = K.sub, fontSize = 13.sp)
        }
        Switch(
            checked, null,
            colors = SwitchDefaults.colors(checkedTrackColor = a, checkedThumbColor = K.onAccent, uncheckedTrackColor = K.glass, uncheckedThumbColor = K.sub, uncheckedBorderColor = K.stroke),
        )
    }
}

@Composable
fun Segmented(options: List<String>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    val a = LocalAccent.current
    Glass(modifier, radius = 24) {
        Row(Modifier.padding(4.dp)) {
            options.forEachIndexed { i, o ->
                val on = i == selected
                Box(
                    Modifier.weight(1f).heightIn(min = 44.dp).clip(RoundedCornerShape(20.dp))
                        .background(if (on) a else Color.Transparent)
                        .clickable(role = Role.RadioButton) { onSelect(i) }
                        .semantics { contentDescription = o + if (on) ", selected" else "" },
                    contentAlignment = Alignment.Center,
                ) { Text(o, color = if (on) K.onAccent else K.text, fontSize = 15.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium) }
            }
        }
    }
}

@Composable
fun Dot(color: Color, size: Int = 9) = Box(Modifier.size(size.dp).clip(CircleShape).background(color))

@Composable
fun Banner(text: String, color: Color, modifier: Modifier = Modifier) {
    Glass(modifier.fillMaxWidth(), radius = 18) {
        Row(Modifier.padding(14.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
            Dot(color)
            Text(text, color = K.text, fontSize = 15.sp)
        }
    }
}
