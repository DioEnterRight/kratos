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
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

enum class Glyph { Mic, Send, Stop, Home, Pc, Sliders, Refresh, Copy, Paste, Qr, Expand, Close, Down, Up, NewChat, External, Next, Quote, Shield, Unlink }

/** One family: 24 grid, one stroke weight, round caps. Decorative; the parent supplies the label. */
@Composable
fun GlyphIcon(g: Glyph, tint: Color, size: Dp = 24.dp, modifier: Modifier = Modifier) {
    Canvas(modifier.size(size)) {
        val u = this.size.minDimension / 24f
        val w = 1.75f * u
        val sw = Stroke(width = w, cap = StrokeCap.Round, join = StrokeJoin.Round)
        fun o(x: Float, y: Float) = Offset(x * u, y * u)
        fun line(x1: Float, y1: Float, x2: Float, y2: Float) = drawLine(tint, o(x1, y1), o(x2, y2), w, StrokeCap.Round)
        fun rect(x: Float, y: Float, wd: Float, h: Float, r: Float) =
            drawRoundRect(tint, o(x, y), Size(wd * u, h * u), CornerRadius(r * u), style = sw)
        fun path(vararg p: Float, close: Boolean = false) {
            val out = Path()
            out.moveTo(p[0] * u, p[1] * u)
            var i = 2
            while (i < p.size) { out.lineTo(p[i] * u, p[i + 1] * u); i += 2 }
            if (close) out.close()
            drawPath(out, tint, style = sw)
        }
        when (g) {
            Glyph.Mic -> {
                rect(9f, 3f, 6f, 11f, 3f)
                val p = Path().apply { moveTo(5.5f * u, 11f * u); cubicTo(5.5f * u, 19.6f * u, 18.5f * u, 19.6f * u, 18.5f * u, 11f * u) }
                drawPath(p, tint, style = sw)
                line(12f, 17.6f, 12f, 21f)
            }
            Glyph.Send -> { line(12f, 19f, 12f, 5f); path(6f, 11f, 12f, 5f, 18f, 11f) }
            Glyph.Stop -> rect(6.5f, 6.5f, 11f, 11f, 2.5f)
            Glyph.Home -> { drawCircle(tint, 8.5f * u, o(12f, 12f), style = sw); drawCircle(tint, 3f * u, o(12f, 12f), style = sw) }
            Glyph.Pc -> { rect(3f, 4.5f, 18f, 12f, 2.5f); line(8.5f, 20f, 15.5f, 20f); line(12f, 16.5f, 12f, 20f) }
            Glyph.Sliders -> {
                line(4f, 8f, 6f, 8f); line(12f, 8f, 20f, 8f); drawCircle(tint, 3f * u, o(9f, 8f), style = sw)
                line(4f, 16f, 12f, 16f); line(18f, 16f, 20f, 16f); drawCircle(tint, 3f * u, o(15f, 16f), style = sw)
            }
            Glyph.Refresh -> {
                drawArc(tint, 20f, 290f, false, o(5f, 5f), Size(14f * u, 14f * u), style = sw)
                path(19f, 4f, 18.6f, 8.6f, 14f, 8.2f)
            }
            Glyph.Copy -> { rect(8f, 8f, 12f, 12f, 3f); path(16f, 5f, 15f, 4f, 5.5f, 4f, 4f, 5.5f, 4f, 15f, 5f, 16f) }
            Glyph.Paste -> { rect(5f, 5f, 14f, 16f, 3f); rect(9f, 3f, 6f, 4f, 1.5f); line(9f, 12f, 15f, 12f); line(9f, 16f, 13f, 16f) }
            Glyph.Qr -> {
                rect(4f, 4f, 6f, 6f, 1.5f); rect(14f, 4f, 6f, 6f, 1.5f); rect(4f, 14f, 6f, 6f, 1.5f)
                line(14f, 14f, 16f, 14f); line(20f, 14f, 20f, 16f); line(14f, 18f, 14f, 20f); line(18f, 20f, 20f, 20f); line(17f, 17f, 17f, 17f)
            }
            Glyph.Expand -> { path(14f, 4f, 20f, 4f, 20f, 10f); path(10f, 20f, 4f, 20f, 4f, 14f); line(20f, 4f, 14f, 10f); line(4f, 20f, 10f, 14f) }
            Glyph.Close -> { line(6f, 6f, 18f, 18f); line(18f, 6f, 6f, 18f) }
            Glyph.NewChat -> { path(12f, 4.5f, 7f, 4.5f, 4.5f, 7f, 4.5f, 17f, 7f, 19.5f, 17f, 19.5f, 19.5f, 17f, 19.5f, 12f); path(18f, 3.2f, 20.8f, 6f, 13f, 13.8f, 9.6f, 14.4f, 10.2f, 11f, close = true) }
            Glyph.External -> { path(11f, 5f, 7f, 5f, 5f, 7f, 5f, 17f, 7f, 19f, 17f, 19f, 19f, 17f, 19f, 13f); path(14.5f, 4f, 20f, 4f, 20f, 9.5f); line(20f, 4f, 12f, 12f) }
            Glyph.Next -> path(9.5f, 6f, 15.5f, 12f, 9.5f, 18f)
            Glyph.Quote -> { line(5f, 5f, 5f, 19f); line(10f, 7f, 19f, 7f); line(10f, 12f, 19f, 12f); line(10f, 17f, 15f, 17f) }
            Glyph.Shield -> { path(12f, 3.5f, 19f, 6f, 19f, 11.5f, 17f, 16.5f, 12f, 20.5f, 7f, 16.5f, 5f, 11.5f, 5f, 6f, close = true); line(12f, 8.5f, 12f, 12.5f); line(12f, 15.6f, 12f, 15.6f) }
            Glyph.Unlink -> { path(10f, 7f, 12.5f, 4.5f, 16.5f, 4.5f, 19.5f, 7.5f, 19.5f, 11.5f, 17f, 14f); path(14f, 17f, 11.5f, 19.5f, 7.5f, 19.5f, 4.5f, 16.5f, 4.5f, 12.5f, 7f, 10f); line(4f, 4f, 20f, 20f) }
            Glyph.Down -> path(6f, 9f, 12f, 15f, 18f, 9f)
            Glyph.Up -> path(6f, 15f, 12f, 9f, 18f, 15f)
        }
    }
}
