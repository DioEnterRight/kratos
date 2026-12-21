package app.kratos.mobile.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

enum class Glyph { Mic, Send, Stop, Home, Pc, Sliders, Refresh, Copy, Paste, Qr }

/** Decorative icons drawn as strokes; the parent supplies the content description. */
@Composable
fun GlyphIcon(g: Glyph, tint: Color, size: Dp = 24.dp, modifier: Modifier = Modifier) {
    Canvas(modifier.size(size)) {
        val u = this.size.minDimension / 24f
        val sw = Stroke(width = 1.9f * u, cap = StrokeCap.Round, join = androidx.compose.ui.graphics.StrokeJoin.Round)
        fun o(x: Float, y: Float) = Offset(x * u, y * u)
        when (g) {
            Glyph.Mic -> {
                drawRoundRect(tint, o(9f, 3f), Size(6f * u, 11f * u), CornerRadius(3f * u), style = sw)
                val p = Path().apply { moveTo(5.5f * u, 11f * u); cubicTo(5.5f * u, 17f * u, 18.5f * u, 17f * u, 18.5f * u, 11f * u) }
                drawPath(p, tint, style = sw)
                drawLine(tint, o(12f, 16.5f), o(12f, 20.5f), 1.9f * u, StrokeCap.Round)
            }
            Glyph.Send -> {
                val p = Path().apply { moveTo(4f * u, 12f * u); lineTo(20f * u, 4f * u); lineTo(14f * u, 20f * u); lineTo(11f * u, 13f * u); close() }
                drawPath(p, tint, style = sw)
            }
            Glyph.Stop -> drawRoundRect(tint, o(6f, 6f), Size(12f * u, 12f * u), CornerRadius(2.5f * u))
            Glyph.Home -> {
                drawCircle(tint, 8f * u, o(12f, 12f), style = sw)
                drawCircle(tint, 2.6f * u, o(12f, 12f))
            }
            Glyph.Pc -> {
                drawRoundRect(tint, o(3f, 4f), Size(18f * u, 12f * u), CornerRadius(2.5f * u), style = sw)
                drawLine(tint, o(8f, 20f), o(16f, 20f), 1.9f * u, StrokeCap.Round)
                drawLine(tint, o(12f, 16f), o(12f, 20f), 1.9f * u, StrokeCap.Round)
            }
            Glyph.Sliders -> {
                for ((y, x) in listOf(6f to 8f, 12f to 15f, 18f to 10f)) {
                    drawLine(tint, o(4f, y), o(20f, y), 1.9f * u, StrokeCap.Round)
                    drawCircle(Color(0xFF050608), 2.9f * u, o(x, y))
                    drawCircle(tint, 2.9f * u, o(x, y), style = sw)
                }
            }
            Glyph.Refresh -> {
                drawArc(tint, 40f, 280f, false, o(5f, 5f), Size(14f * u, 14f * u), style = sw)
                val p = Path().apply { moveTo(17f * u, 3f * u); lineTo(18.5f * u, 7.8f * u); lineTo(13.8f * u, 6.5f * u) }
                drawPath(p, tint, style = sw)
            }
            Glyph.Copy -> {
                drawRoundRect(tint, o(8f, 8f), Size(11f * u, 12f * u), CornerRadius(2.5f * u), style = sw)
                val p = Path().apply { moveTo(16f * u, 5f * u); lineTo(16f * u, 4.5f * u); lineTo(6f * u, 4.5f * u); lineTo(5f * u, 5.5f * u); lineTo(5f * u, 15f * u) }
                drawPath(p, tint, style = sw)
            }
            Glyph.Paste -> {
                drawRoundRect(tint, o(5f, 5f), Size(14f * u, 15f * u), CornerRadius(2.5f * u), style = sw)
                drawRoundRect(tint, o(9f, 3f), Size(6f * u, 4f * u), CornerRadius(1.5f * u), style = sw)
            }
            Glyph.Qr -> {
                for ((x, y) in listOf(4f to 4f, 14f to 4f, 4f to 14f)) drawRoundRect(tint, o(x, y), Size(6f * u, 6f * u), CornerRadius(1.5f * u), style = sw)
                drawCircle(tint, 1.4f * u, o(16f, 16f)); drawCircle(tint, 1.4f * u, o(19f, 19f)); drawCircle(tint, 1.4f * u, o(14.5f, 19.5f))
            }
        }
    }
}
