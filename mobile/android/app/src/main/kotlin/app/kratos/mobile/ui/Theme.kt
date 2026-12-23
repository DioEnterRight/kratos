package app.kratos.mobile.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

/** Colour tokens. Surfaces are neutral; the one accent belongs to the core and the active control. */
object K {
    val bg = Color(0xFF050607)
    val surface = Color(0xFF0E1013)
    val surfaceHigh = Color(0xFF171A1F)
    /** A control on top of a surface. */
    val raised = Color(0xFF242930)
    val hairline = Color(0x14FFFFFF)
    val highlight = Color(0x24FFFFFF)
    val text = Color(0xFFF3F4F6)
    val sub = Color(0xFFA6ADB8) // over 7:1 on bg and on both surfaces
    val faint = Color(0xFF6B7280) // decoration and disabled only
    val ok = Color(0xFF5BE49B)
    val warn = Color(0xFFFBBF24)
    val bad = Color(0xFFFF7B7B)
    val onAccent = Color(0xFF04070A)
}

val LocalAccent = staticCompositionLocalOf { Color(0xFF00E5FF) }

/** Type scale: 12 minimum, 13 secondary, 15 body, 18 title, 28 state word. Platform face, sentence case. */
object T {
    private val face = FontFamily.SansSerif
    val state = TextStyle(fontFamily = face, fontWeight = FontWeight.Light, fontSize = 28.sp, lineHeight = 36.sp, letterSpacing = (-0.4).sp)
    val screen = TextStyle(fontFamily = face, fontWeight = FontWeight.Normal, fontSize = 28.sp, lineHeight = 36.sp, letterSpacing = (-0.4).sp)
    val reply = TextStyle(fontFamily = face, fontSize = 18.sp, lineHeight = 28.sp) // room for Devanagari marks
    val title = TextStyle(fontFamily = face, fontWeight = FontWeight.Medium, fontSize = 18.sp, lineHeight = 24.sp)
    val body = TextStyle(fontFamily = face, fontSize = 15.sp, lineHeight = 22.sp)
    val label = TextStyle(fontFamily = face, fontWeight = FontWeight.Medium, fontSize = 15.sp, lineHeight = 20.sp)
    val small = TextStyle(fontFamily = face, fontSize = 13.sp, lineHeight = 18.sp)
    val tiny = TextStyle(fontFamily = face, fontWeight = FontWeight.Medium, fontSize = 12.sp, lineHeight = 16.sp)
    /** Numbers that change keep their width. */
    val figure = TextStyle(fontFamily = face, fontWeight = FontWeight.Light, fontSize = 24.sp, lineHeight = 30.sp, fontFeatureSettings = "tnum")
    val wordmark = TextStyle(fontFamily = face, fontWeight = FontWeight.Medium, fontSize = 13.sp, letterSpacing = 5.sp)
}

@Composable
fun KratosTheme(accent: Color, content: @Composable () -> Unit) {
    val scheme = darkColorScheme(
        primary = accent, onPrimary = K.onAccent, secondary = accent, onSecondary = K.onAccent,
        background = K.bg, onBackground = K.text, surface = K.surface, onSurface = K.text, onSurfaceVariant = K.sub,
        surfaceVariant = K.surfaceHigh, surfaceContainerLowest = K.bg, surfaceContainerLow = K.surface, surfaceContainer = K.surface,
        surfaceContainerHigh = K.surfaceHigh, surfaceContainerHighest = K.surfaceHigh, surfaceTint = Color.Transparent, secondaryContainer = K.surfaceHigh, onSecondaryContainer = K.text, scrim = Color.Black,
        outline = K.highlight, outlineVariant = K.hairline, error = K.bad,
    )
    val type = Typography(headlineSmall = T.title, titleLarge = T.title, labelMedium = T.tiny, bodyLarge = T.body, bodyMedium = T.body, labelLarge = T.label)
    CompositionLocalProvider(LocalAccent provides accent) {
        MaterialTheme(colorScheme = scheme, typography = type, content = content)
    }
}
