package app.kratos.mobile.ui

import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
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
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlin.math.PI
import kotlin.math.acos
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt
import kotlin.random.Random

private const val OUTER = 1100
private const val INNER = 300
private const val N = OUTER + INNER
private const val STREAKS = 72
private const val DEPTHS = 6
private const val TWINKLES = 2
private const val BUCKETS = DEPTHS * TWINKLES

/** Two thick shells of points (the inner one turns faster) and short filaments orbiting them. */
private object Sphere {
    val x = FloatArray(N)
    val y = FloatArray(N)
    val z = FloatArray(N)
    val phase = FloatArray(N)

    // each filament runs on a circle spanned by two unit vectors
    val u = FloatArray(STREAKS * 3)
    val v = FloatArray(STREAKS * 3)
    val orbit = FloatArray(STREAKS)
    val rate = FloatArray(STREAKS)

    init {
        val random = Random(7)
        val golden = (PI * (3 - sqrt(5.0))).toFloat()
        fun shell(from: Int, count: Int, radius: Float, depth: Float) {
            for (i in 0 until count) {
                val h = 1f - 2f * (i + 0.5f) / count
                val ring = sqrt(1f - h * h)
                val jitter = random.nextFloat()
                val r = radius * (1f - depth * jitter * jitter)
                x[from + i] = cos(golden * i) * ring * r
                y[from + i] = h * r
                z[from + i] = sin(golden * i) * ring * r
                phase[from + i] = random.nextFloat() * 6.2832f
            }
        }
        shell(0, OUTER, 1f, 0.2f)
        shell(OUTER, INNER, 0.56f, 0.55f)
        for (i in 0 until STREAKS) {
            val tilt = acos(1f - 2f * random.nextFloat())
            val turn = random.nextFloat() * 6.2832f
            val nx = sin(tilt) * cos(turn); val ny = cos(tilt); val nz = sin(tilt) * sin(turn)
            // any direction across the normal, then the third axis
            var ux = -nz; var uy = 0f; var uz = nx
            val len = sqrt(ux * ux + uz * uz).coerceAtLeast(0.001f)
            ux /= len; uz /= len
            u[i * 3] = ux; u[i * 3 + 1] = uy; u[i * 3 + 2] = uz
            v[i * 3] = ny * uz - nz * uy; v[i * 3 + 1] = nz * ux - nx * uz; v[i * 3 + 2] = nx * uy - ny * ux
            orbit[i] = 0.62f + 0.46f * random.nextFloat()
            rate[i] = (0.5f + random.nextFloat()) * (if (i % 3 == 0) -1f else 1f)
        }
    }
}

/** Buffers reused every frame: points are drawn in one call per depth, so a frame costs a handful of draws. */
private class Frame {
    val points = Array(BUCKETS) { FloatArray(N * 2) }
    val count = IntArray(BUCKETS)
    val lines = Array(2) { FloatArray(STREAKS * 4) }
    val lineCount = IntArray(2)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        strokeCap = Paint.Cap.ROUND
        style = Paint.Style.STROKE
        // light adds up where points overlap
        xfermode = PorterDuffXfermode(PorterDuff.Mode.ADD)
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
    val frame = remember { Frame() }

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
        drawCircle(Brush.radialGradient(0f to accent.copy(alpha = glow), 0.55f to accent.copy(alpha = glow * 0.35f), 1f to Color.Transparent, center = c, radius = unit), unit, c)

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

        val ct = cos(0.38f); val st = sin(0.38f)
        val bright = lerp(accent, Color.White, 0.6f)
        // the soft body of light the points float in
        val body = core * 0.9f
        drawCircle(Brush.radialGradient(0f to accent.copy(alpha = 0.34f + voice * 0.2f), 0.45f to accent.copy(alpha = 0.13f), 1f to Color.Transparent, center = c, radius = body), body, c)

        frame.count.fill(0)
        // a core shrunk by the keyboard needs fewer points
        val step = if (unit < 100.dp.toPx()) 2 else 1
        val outerCos = cos(turn); val outerSin = sin(turn)
        val innerCos = cos(-turn * 1.7f); val innerSin = sin(-turn * 1.7f)
        for (i in 0 until N step step) {
            val inner = i >= OUTER
            val ca = if (inner) innerCos else outerCos
            val sa = if (inner) innerSin else outerSin
            val x1 = Sphere.x[i] * ca + Sphere.z[i] * sa
            val z1 = -Sphere.x[i] * sa + Sphere.z[i] * ca
            val y2 = Sphere.y[i] * ct - z1 * st
            val z2 = Sphere.y[i] * st + z1 * ct
            val lift = when (state) {
                OrbState.Listening -> 1f + (0.02f + 0.14f * voice) * sin(time * 3f + Sphere.phase[i])
                OrbState.Thinking -> 1f + 0.06f * sin(time * 3f + Sphere.phase[i] + y2 * 4f)
                else -> 1f
            }
            val k = core * lift / (1f + 0.22f * (1f - z2))
            val depth = (((z2 + 1f) * 0.5f * DEPTHS).toInt()).coerceIn(0, DEPTHS - 1)
            val bucket = depth * TWINKLES + (i % TWINKLES)
            val at = frame.count[bucket]
            frame.points[bucket][at] = c.x + x1 * k
            frame.points[bucket][at + 1] = c.y + y2 * k
            frame.count[bucket] = at + 2
        }

        frame.lineCount.fill(0)
        for (i in 0 until STREAKS) {
            val head = time * Sphere.rate[i] * (0.5f + speed) + i * 2.4f
            val tail = head - Sphere.rate[i] * (0.16f + 0.1f * speed)
            val r = Sphere.orbit[i] * core
            var front = 0
            var x0 = 0f; var y0 = 0f; var x1 = 0f; var y1 = 0f
            for (end in 0..1) {
                val angle = if (end == 0) tail else head
                val cu = cos(angle); val su = sin(angle)
                val px = Sphere.u[i * 3] * cu + Sphere.v[i * 3] * su
                val py = Sphere.u[i * 3 + 1] * cu + Sphere.v[i * 3 + 1] * su
                val pz = Sphere.u[i * 3 + 2] * cu + Sphere.v[i * 3 + 2] * su
                val tz = py * st + pz * ct
                val k = r / (1f + 0.22f * (1f - tz))
                if (end == 0) { x0 = c.x + px * k; y0 = c.y + (py * ct - pz * st) * k }
                else { x1 = c.x + px * k; y1 = c.y + (py * ct - pz * st) * k; front = if (tz > 0f) 1 else 0 }
            }
            val at = frame.lineCount[front]
            val line = frame.lines[front]
            line[at] = x0; line[at + 1] = y0; line[at + 2] = x1; line[at + 3] = y1
            frame.lineCount[front] = at + 4
        }

        val scale = unit
        drawIntoCanvas { canvas ->
            val native = canvas.nativeCanvas
            val paint = frame.paint
            for (side in 0..1) {
                paint.strokeWidth = scale * (if (side == 0) 0.004f else 0.006f)
                paint.color = accent.copy(alpha = if (side == 0) 0.22f else 0.55f).toArgb()
                native.drawLines(frame.lines[side], 0, frame.lineCount[side], paint)
            }
            for (depth in 0 until DEPTHS) {
                val near = depth / (DEPTHS - 1f)
                val tone = lerp(accent, bright, near * near)
                val width = scale * (0.0055f + 0.0125f * near * near)
                for (group in 0 until TWINKLES) {
                    val bucket = depth * TWINKLES + group
                    val twinkle = 0.78f + 0.22f * sin(time * 1.9f + group * 3.14f + depth)
                    // the nearest points carry a faint halo
                    if (depth == DEPTHS - 1) {
                        paint.strokeWidth = width * 3.2f
                        paint.color = accent.copy(alpha = 0.10f * twinkle).toArgb()
                        native.drawPoints(frame.points[bucket], 0, frame.count[bucket], paint)
                    }
                    paint.strokeWidth = width
                    paint.color = tone.copy(alpha = (0.14f + 0.76f * near * near) * twinkle).toArgb()
                    native.drawPoints(frame.points[bucket], 0, frame.count[bucket], paint)
                }
            }
        }

        // a hot centre with no edge
        val heart = unit * (0.24f + voice * 0.08f)
        drawCircle(
            Brush.radialGradient(
                0f to Color.White.copy(alpha = 0.92f), 0.16f to bright.copy(alpha = 0.7f), 0.45f to accent.copy(alpha = 0.26f),
                1f to Color.Transparent, center = c, radius = heart,
            ),
            heart, c, blendMode = BlendMode.Plus,
        )
    }
}

private fun DrawScope.arc(c: Offset, r: Float, start: Float, sweep: Float, color: Color, width: Float) =
    drawArc(color, start, sweep, false, Offset(c.x - r, c.y - r), Size(r * 2, r * 2), style = Stroke(width, cap = StrokeCap.Round))
