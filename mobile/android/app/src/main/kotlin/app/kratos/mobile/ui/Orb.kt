package app.kratos.mobile.ui

import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt

private const val N = 320

private object Sphere {
    val x = FloatArray(N)
    val y = FloatArray(N)
    val z = FloatArray(N)
    val phase = FloatArray(N)

    init {
        val golden = (PI * (3 - sqrt(5.0))).toFloat()
        for (i in 0 until N) {
            val h = 1f - 2f * (i + 0.5f) / N
            val r = sqrt(1f - h * h)
            x[i] = cos(golden * i) * r; y[i] = h; z[i] = sin(golden * i) * r
            phase[i] = ((i * 7919) % 100) / 100f
        }
    }
}

/**
 * The core: a particle sphere inside a turning bezel and three arcs. Idle drifts, listening follows the
 * voice (`level`), thinking spins up, speaking pulses. Still when motion is off or the app is hidden.
 */
@Composable
fun Orb(state: OrbState, accent: Color, modifier: Modifier = Modifier, level: Float = 0f) {
    val ctx = LocalContext.current
    val reduced = remember {
        android.provider.Settings.Global.getFloat(ctx.contentResolver, android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val running = !reduced && life.isAtLeast(Lifecycle.State.RESUMED)
    val idle by rememberUpdatedState(state == OrbState.Idle)
    // Phases are integrated, not computed from time, so a change of speed never makes anything jump.
    var time by remember { mutableFloatStateOf(0f) }
    var turn by remember { mutableFloatStateOf(0.6f) }

    val dur = if (reduced) 0 else 500
    val spin by animateFloatAsState(
        when (state) { OrbState.Idle -> 0.16f; OrbState.Listening -> 0.34f; OrbState.Thinking -> 1.5f; OrbState.Speaking -> 0.5f },
        tween(dur, easing = FastOutSlowInEasing), label = "spin",
    )
    val glow by animateFloatAsState(
        when (state) { OrbState.Idle -> 0.14f; OrbState.Listening -> 0.26f; OrbState.Thinking -> 0.22f; OrbState.Speaking -> 0.30f },
        tween(dur), label = "glow",
    )
    val sweep by animateFloatAsState(
        when (state) { OrbState.Idle -> 46f; OrbState.Listening -> 96f; OrbState.Thinking -> 150f; OrbState.Speaking -> 110f },
        tween(dur, easing = FastOutSlowInEasing), label = "sweep",
    )
    val voice by animateFloatAsState(level.coerceIn(0f, 1f), tween(if (reduced) 0 else 120), label = "voice")
    val speed by rememberUpdatedState(spin)

    LaunchedEffect(running) {
        if (!running) return@LaunchedEffect
        var last = 0L
        while (true) {
            withFrameNanos { now ->
                // a resting core redraws at 30 frames a second, a busy one at the display rate
                if (last == 0L) last = now
                else if (!idle || now - last >= 32_000_000L) {
                    val dt = ((now - last) / 1_000_000_000f).coerceAtMost(0.05f)
                    time += dt
                    turn += dt * speed
                    last = now
                }
            }
        }
    }

    Canvas(modifier.fillMaxSize()) {
        val c = Offset(size.width / 2, size.height / 2)
        val unit = minOf(size.width, size.height) / 2f
        if (unit <= 0f) return@Canvas
        val pulse = when (state) {
            OrbState.Speaking -> 0.035f * sin(time * 8.5f) + voice * 0.05f
            OrbState.Listening -> voice * 0.12f
            OrbState.Thinking -> 0.018f * sin(time * 3.2f)
            OrbState.Idle -> 0.012f * sin(time * 1.3f)
        }
        val core = unit * 0.56f * (1f + pulse)
        drawCircle(Brush.radialGradient(listOf(accent.copy(alpha = glow), Color.Transparent), c, unit), unit, c)

        // bezel: fine ticks, turning against the sphere
        val ticks = 72
        val bezel = unit * 0.86f
        for (i in 0 until ticks) {
            val a = (i * 2.0 * PI / ticks).toFloat() - turn * 0.12f
            val long = i % 6 == 0
            val inner = bezel - unit * (if (long) 0.055f else 0.028f)
            drawLine(
                accent.copy(alpha = if (long) 0.42f else 0.16f),
                Offset(c.x + cos(a) * inner, c.y + sin(a) * inner),
                Offset(c.x + cos(a) * bezel, c.y + sin(a) * bezel),
                1.dp.toPx(), StrokeCap.Round,
            )
        }
        arc(c, unit * 0.74f, turn * 70f, sweep, accent.copy(alpha = 0.75f), 2.dp.toPx())
        arc(c, unit * 0.74f, turn * 70f + 180f, sweep * 0.55f, accent.copy(alpha = 0.35f), 2.dp.toPx())
        arc(c, unit * 0.68f, -turn * 45f + 90f, sweep * 0.8f, accent.copy(alpha = 0.22f), 1.dp.toPx())

        val ca = cos(turn); val sa = sin(turn)
        val ct = cos(0.38f); val st = sin(0.38f)
        val bright = lerp(accent, Color.White, 0.55f)
        for (i in 0 until N) {
            val x1 = Sphere.x[i] * ca + Sphere.z[i] * sa
            val z1 = -Sphere.x[i] * sa + Sphere.z[i] * ca
            val y2 = Sphere.y[i] * ct - z1 * st
            val z2 = Sphere.y[i] * st + z1 * ct
            val wave = sin(time * 3f + Sphere.phase[i] * 6.28f)
            val lift = when (state) { OrbState.Listening -> 1f + (0.03f + 0.14f * voice) * wave; OrbState.Thinking -> 1f + 0.06f * wave; else -> 1f }
            val k = core * lift / (1f + 0.2f * (1f - z2))
            val depth = (z2 + 1f) / 2f
            val twinkle = 0.6f + 0.4f * sin(time * 1.7f + Sphere.phase[i] * 6.28f)
            val alpha = ((0.12f + 0.88f * depth * depth) * twinkle).coerceIn(0.06f, 1f)
            val tone = if (depth > 0.86f) bright else accent
            drawCircle(tone.copy(alpha = alpha), unit * (0.004f + 0.009f * depth), Offset(c.x + x1 * k, c.y + y2 * k))
        }
        val heart = unit * (0.2f + voice * 0.05f)
        drawCircle(Brush.radialGradient(listOf(bright.copy(alpha = 0.95f), accent.copy(alpha = 0.35f), Color.Transparent), c, heart), heart, c)
    }
}

private fun DrawScope.arc(c: Offset, r: Float, start: Float, sweep: Float, color: Color, width: Float) =
    drawArc(color, start, sweep, false, Offset(c.x - r, c.y - r), Size(r * 2, r * 2), style = Stroke(width, cap = StrokeCap.Round))
