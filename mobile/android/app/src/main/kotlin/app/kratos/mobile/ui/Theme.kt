package app.kratos.mobile.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.background

object K {
    val bg = Color(0xFF050608)
    val glass = Color(0x14FFFFFF)
    val glassStrong = Color(0x24FFFFFF)
    val stroke = Color(0x26FFFFFF)
    val text = Color(0xFFF2F4F7)
    val sub = Color(0xFFA1A9B5)     // 8.6:1 on bg
    val ok = Color(0xFF6EE7B7)
    val warn = Color(0xFFFBBF24)
    val bad = Color(0xFFFCA5A5)
    val onAccent = Color(0xFF04070A)
}

val LocalAccent = staticCompositionLocalOf { Color(0xFF7DD3FC) }

private val type = Typography(
    displayLarge = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Light, fontSize = 34.sp, letterSpacing = (-0.5).sp),
    titleLarge = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Medium, fontSize = 20.sp, letterSpacing = (-0.2).sp),
    titleMedium = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Medium, fontSize = 16.sp),
    bodyLarge = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Normal, fontSize = 17.sp, lineHeight = 24.sp, letterSpacing = (-0.1).sp),
    bodyMedium = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Normal, fontSize = 15.sp, lineHeight = 21.sp),
    labelLarge = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Medium, fontSize = 15.sp),
    labelSmall = TextStyle(fontFamily = FontFamily.SansSerif, fontWeight = FontWeight.Medium, fontSize = 12.sp, letterSpacing = 1.2.sp),
)

@Composable
fun KratosTheme(accent: Color, content: @Composable () -> Unit) {
    val scheme = darkColorScheme(
        primary = accent, onPrimary = K.onAccent, background = K.bg, onBackground = K.text,
        surface = K.bg, onSurface = K.text, onSurfaceVariant = K.sub, outline = K.stroke,
        error = K.bad,
    )
    CompositionLocalProvider(LocalAccent provides accent) {
        MaterialTheme(colorScheme = scheme, typography = type, content = content)
    }
}

/** Glass surface: translucent fill, hairline border. No glow, no gradient box. */
@Composable
fun Glass(modifier: Modifier = Modifier, radius: Int = 22, strong: Boolean = false, content: @Composable BoxScope.() -> Unit) {
    val shape = RoundedCornerShape(radius.dp)
    Box(modifier.clip(shape).background(if (strong) K.glassStrong else K.glass).border(1.dp, K.stroke, shape), content = content)
}
