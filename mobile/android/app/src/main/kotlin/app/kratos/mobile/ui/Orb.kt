package app.kratos.mobile.ui

import android.graphics.Canvas as NativeCanvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.SweepGradient
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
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
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.sin
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

// A pose is how much of each part is there. States differ in shape, so they read in a still frame too.
private const val SCALE = 0; private const val BODY = 1; private const val DUST = 2; private const val CORE = 3; private const val RIM = 4
private const val CORONA = 5; private const val RIPPLE = 6; private const val INWARD = 7; private const val ECHO = 8; private const val COMET = 9
private const val SILK = 10; private const val PARTS = 11

private fun pose(s: OrbState): FloatArray = when (s) {
    //                                    scale body  dust  core  rim  corona ripple inward echo comet silk
    OrbState.Ready -> floatArrayOf(1f, 1f, 1f, 1f, 0.62f, 1f, 0f, 0f, 0f, 0f, 1f)
    OrbState.Listening -> floatArrayOf(1f, 0.9f, 1f, 0.9f, 0.95f, 1f, 1f, 0f, 0f, 0f, 1f)
    OrbState.Thinking -> floatArrayOf(0.97f, 0.7f, 0.8f, 1.35f, 0.30f, 0.4f, 0f, 1f, 0f, 0f, 1f)
    OrbState.Speaking -> floatArrayOf(1f, 1.1f, 1f, 1.1f, 1f, 0.7f, 0f, 0f, 1f, 0f, 1f)
    OrbState.Working -> floatArrayOf(0.94f, 0.75f, 0.85f, 0.85f, 0.35f, 0.3f, 0f, 0f, 0f, 1f, 1f)
    OrbState.Stopped -> floatArrayOf(0.50f, 0.55f, 0.55f, 0.30f, 0.45f, 0f, 0f, 0f, 0f, 0f, 0f)
    OrbState.Offline -> floatArrayOf(1f, 0f, 0f, 0f, 0.62f, 0f, 0f, 0f, 0f, 0f, 0f)
}

private val POSES = Array(OrbState.entries.size) { pose(OrbState.entries[it]) }

private const val TAU = (2 * PI).toFloat()
private const val SHADES = 7
private const val OUTLINE = 180
/** The moment a still frame shows. */
private const val STILL_TIME = 1.3f
private const val STILL_TURN = 0.6f
private const val STILL_LEVEL = 0.6f

/** Paint, shaders and buffers that live as long as the core, so a frame allocates nothing. */
private class OrbPainter {
    private val light = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply {
        // light adds up where it overlaps
        xfermode = PorterDuffXfermode(PorterDuff.Mode.ADD)
        strokeCap = Paint.Cap.ROUND
    }
    private var tint = 0
    private lateinit var halo: Shader
    private lateinit var body: Shader
    private lateinit var core: Shader
    private lateinit var heart: Shader
    private lateinit var spark: Shader
    private lateinit var sweepRim: Shader
    private lateinit var sweepTail: Shader
    private var accent = Color.White
    private var bright = Color.White
    private var pale = Color.White
    private val matrix = Matrix()
    private val box = RectF()
    private val outline = Path()
    private val grains = Array(SHADES) { FloatArray(OrbField.DUST * 2) }
    private val outer = FloatArray(OrbField.DUST * 2)
    private val counts = IntArray(SHADES)
    private val silk = Array(SHADES) { FloatArray(OrbField.SILK * OrbField.FILAMENTS * 2) }
    private val silkCounts = IntArray(SHADES)

    private fun glow(color: Color, vararg stops: Pair<Float, Float>): Shader = RadialGradient(
        0f, 0f, 1f, IntArray(stops.size) { color.copy(alpha = stops[it].second).toArgb() }, FloatArray(stops.size) { stops[it].first }, Shader.TileMode.CLAMP,
    )

    private fun retint(c: Color) {
        if (tint == c.toArgb()) return
        tint = c.toArgb(); accent = c; bright = lerp(c, Color.White, 0.55f); pale = lerp(c, Color.White, 0.35f)
        // peaks are stored at full strength; the paint's alpha sets how much of it shows
        halo = glow(c, 0f to 0.80f, 0.60f to 1f, 0.66f to 0.80f, 0.80f to 0.29f, 1f to 0f)
        body = glow(c, 0f to 1f, 0.30f to 0.43f, 0.75f to 0.15f, 0.96f to 0.33f, 1f to 0f)
        core = glow(c, 0f to 1f, 0.18f to 0.60f, 0.45f to 0.20f, 1f to 0f)
        heart = glow(lerp(c, Color.White, 0.85f), 0f to 1f, 0.10f to 0.65f, 0.28f to 0.26f, 0.60f to 0.06f, 1f to 0f)
        spark = glow(c, 0f to 1f, 0.30f to 0.36f, 1f to 0f)
        // brighter on one side, as if lit
        val steps = 25
        sweepRim = SweepGradient(0f, 0f, IntArray(steps) {
            val lit = 0.5f + 0.5f * (0.45f + 0.55f * cos(it * TAU / (steps - 1)))
            bright.copy(alpha = (0.12f + 0.85f * lit.pow(1.6f)).coerceIn(0f, 1f)).toArgb()
        }, null)
        val tail = 0.30f
        sweepTail = SweepGradient(0f, 0f, intArrayOf(bright.copy(alpha = 0f).toArgb(), bright.copy(alpha = 0.22f).toArgb(), bright.toArgb(), bright.copy(alpha = 0f).toArgb(), bright.copy(alpha = 0f).toArgb()),
            floatArrayOf(0f, tail * 0.5f, tail, tail + 0.004f, 1f))
    }

    private fun disc(c: NativeCanvas, shader: Shader, x: Float, y: Float, r: Float, strength: Float) {
        if (strength <= 0.004f || r <= 0f) return
        matrix.setScale(r, r); matrix.postTranslate(x, y); shader.setLocalMatrix(matrix)
        light.style = Paint.Style.FILL; light.shader = shader; light.color = -1; light.alpha = (strength.coerceIn(0f, 1f) * 255).toInt()
        c.drawCircle(x, y, r, light)
        light.shader = null
    }

    private fun ink(color: Color, alpha: Float) { light.color = color.copy(alpha = alpha.coerceIn(0f, 1f)).toArgb() }

    /** How far the shell is pushed out at this angle, -1..1. */
    private fun wave(angle: Float, t: Float) = 0.5f * sin(5 * angle + t * 2.3f) + 0.32f * sin(8 * angle - t * 3.1f + 1) + 0.18f * sin(13 * angle + t * 4.3f + 2)

    fun draw(c: NativeCanvas, w: Float, h: Float, hair: Float, color: Color, p: FloatArray, veils: Array<android.graphics.Bitmap>?, veiled: Float, level: Float, t: Float, turn: Float, fine: Boolean) {
        val unit = minOf(w, h) / 2f
        if (unit <= 1f) return
        retint(color)
        val cx = w / 2; val cy = h / 2
        val breath = 1f + 0.012f * sin(t * 1.3f) * p[SILK] + 0.02f * level * p[ECHO]
        val r = unit * 0.66f * p[SCALE] * breath
        val push = p[RIPPLE] * (0.015f + 0.075f * level)

        disc(c, halo, cx, cy, r * 1.55f, 0.15f * (0.25f + 0.75f * p[BODY].coerceAtMost(1f)) * p[SCALE])
        disc(c, body, cx, cy, r, 0.30f * p[BODY])
        if (veils != null && p[BODY] > 0.01f) {
            veil(c, veils[0], cx, cy, r, turn * 12.6f, accent, p[BODY] * veiled)
            veil(c, veils[1], cx, cy, r * 0.97f, 46f - turn * 8.6f, bright, 0.60f * p[BODY] * veiled)
        }

        val step = if (fine) 1 else if (unit > 90f) 2 else 4
        if (p[DUST] > 0.01f) dust(c, cx, cy, r, unit, p, push, t, turn, step)
        if (p[SILK] > 0.01f && p[DUST] > 0.01f) silk(c, cx, cy, r, unit, p, t, turn, step)

        // rim: a thin light, wavy while listening, pulsing while speaking
        val rim = p[RIM] * (1f - p[ECHO] * (0.25f - 0.5f * level * 0.5f))
        outline.rewind()
        if (push > 0.0005f) {
            for (i in 0..OUTLINE) {
                val a = i * TAU / OUTLINE
                val k = r * (1 + push * wave(a, t))
                if (i == 0) outline.moveTo(cx + cos(a) * k, cy + sin(a) * k) else outline.lineTo(cx + cos(a) * k, cy + sin(a) * k)
            }
            outline.close()
        } else outline.addCircle(cx, cy, r, Path.Direction.CW)
        matrix.setRotate((turn * 0.4f - 2.2f) * 57.29578f); matrix.postTranslate(cx, cy); sweepRim.setLocalMatrix(matrix)
        light.style = Paint.Style.STROKE; light.shader = sweepRim; light.color = -1
        stroke(c, unit * 0.034f, 0.10f * rim); stroke(c, unit * 0.014f, 0.24f * rim); stroke(c, maxOf(hair, unit * 0.0052f), rim)
        light.shader = null

        if (p[ECHO] > 0.01f) for (i in 0..1) {
            val q = (t * 0.55f + i * 0.5f) % 1f
            ink(accent, p[ECHO] * (1 - q).pow(1.4f) * (0.25f + 0.5f * level))
            light.strokeWidth = maxOf(hair, unit * (0.012f - 0.006f * q))
            c.drawCircle(cx, cy, r * (1.05f + 0.24f * q), light)
        }
        if (p[COMET] > 0.01f) {
            val orbit = r * 1.17f; val head = t * 2.2f
            ink(accent, 0.10f * p[COMET]); light.strokeWidth = hair
            c.drawCircle(cx, cy, orbit, light)
            matrix.setRotate((head * 57.29578f) - 108f); matrix.postTranslate(cx, cy); sweepTail.setLocalMatrix(matrix)
            light.shader = sweepTail; light.color = -1; light.alpha = (230 * p[COMET].coerceAtMost(1f)).toInt(); light.strokeWidth = maxOf(hair * 1.5f, unit * 0.020f)
            light.strokeCap = Paint.Cap.BUTT
            box.set(cx - orbit, cy - orbit, cx + orbit, cy + orbit)
            c.drawArc(box, head * 57.29578f - 108f, 108f, false, light)
            light.shader = null; light.strokeCap = Paint.Cap.ROUND
            disc(c, spark, cx + cos(head) * orbit, cy + sin(head) * orbit, unit * 0.10f, 0.6f * p[COMET])
            ink(bright, p[COMET]); light.style = Paint.Style.FILL
            c.drawCircle(cx + cos(head) * orbit, cy + sin(head) * orbit, maxOf(hair, unit * 0.012f), light)
        }

        val reach = r * (0.46f + 0.06f * level * p[ECHO])
        disc(c, core, cx, cy, reach, 0.50f * p[CORE])
        disc(c, heart, cx, cy, reach * 0.5f, 0.85f * p[CORE])
    }

    private fun stroke(c: NativeCanvas, width: Float, alpha: Float) {
        light.strokeWidth = width; light.alpha = (alpha.coerceIn(0f, 1f) * 255).toInt()
        c.drawPath(outline, light)
    }

    private fun veil(c: NativeCanvas, b: android.graphics.Bitmap, cx: Float, cy: Float, r: Float, degrees: Float, color: Color, alpha: Float) {
        light.style = Paint.Style.FILL
        ink(color, alpha)
        c.save()
        c.rotate(degrees % 360f, cx, cy)
        box.set(cx - r, cy - r, cx + r, cy + r)
        c.drawBitmap(b, null, box, light)
        c.restore()
    }

    private fun dust(c: NativeCanvas, cx: Float, cy: Float, r: Float, unit: Float, p: FloatArray, push: Float, t: Float, turn: Float, step: Int) {
        val ct = cos(0.42f); val st = sin(0.42f); val ca = cos(turn); val sa = sin(turn)
        counts.fill(0)
        var far = 0
        for (i in 0 until OrbField.DUST step step) {
            val x = OrbField.x[i] * ca + OrbField.z[i] * sa
            val z1 = -OrbField.x[i] * sa + OrbField.z[i] * ca
            val y = OrbField.y[i] * ct - z1 * st
            val z = OrbField.y[i] * st + z1 * ct
            val flat = hypot(x, y)
            var k = r
            if (push > 0.0005f) k *= 1 + push * wave(kotlin.math.atan2(y, x), t) * flat.coerceAtMost(1.2f)
            if (OrbField.corona[i]) {
                if (flat < 0.8f) continue
                outer[far++] = cx + x * k; outer[far++] = cy + y * k
                continue
            }
            val near = ((z + 1.1f) / 2.2f).coerceIn(0f, 1f)
            val a = (0.16f + 0.62f * near * near) * (0.7f + 0.3f * sin(t * 1.7f + OrbField.seed[i] * TAU)) * (1 - 0.45f * ((flat - 0.55f) / 0.45f).coerceIn(0f, 1f))
            val shade = (a / 0.78f * SHADES).toInt().coerceIn(0, SHADES - 1)
            val at = counts[shade]
            grains[shade][at] = cx + x * k; grains[shade][at + 1] = cy + y * k
            counts[shade] = at + 2
        }
        light.style = Paint.Style.STROKE
        for (s in 0 until SHADES) {
            light.strokeWidth = unit * (0.0050f + 0.0045f * s / (SHADES - 1))
            ink(pale, (s + 0.6f) / SHADES * 0.78f * p[DUST])
            c.drawPoints(grains[s], 0, counts[s], light)
        }
        if (p[CORONA] > 0.01f) {
            light.strokeWidth = unit * 0.0062f
            ink(pale, 0.42f * p[CORONA] * p[DUST])
            c.drawPoints(outer, 0, far, light)
        }
    }

    private fun silk(c: NativeCanvas, cx: Float, cy: Float, r: Float, unit: Float, p: FloatArray, t: Float, turn: Float, step: Int) {
        val inn = p[INWARD]
        silkCounts.fill(0)
        for (f in 0 until OrbField.FILAMENTS) {
            val phase = f * 2.1f
            val span = when (f) { 0 -> 2.5f; 1 -> 2.0f; else -> 1.7f } * (1 + 0.5f * inn)
            val radius = when (f) { 0 -> 0.93f; 1 -> 0.86f; else -> 0.78f }
            // turning inward lays every ring towards the eye
            val tilt = when (f) { 0 -> 0.55f; 1 -> -0.7f; else -> 1.25f } * (1 - inn) + 1.25f * inn
            val yaw = when (f) { 0 -> 0.3f; 1 -> 1.2f; else -> -0.6f } * (1 - inn)
            val c1 = cos(tilt); val s1 = sin(tilt); val c2 = cos(yaw); val s2 = sin(yaw)
            val lead = phase + turn * (0.5f + 0.9f * inn)
            for (i in f * OrbField.SILK until (f + 1) * OrbField.SILK step step) {
                val s = OrbField.along[i]
                val a = lead + s * span
                val fray = sin(s * 9 + phase); val fluff = sin(s * 7 + 1 + phase)
                val rad = radius * (1 + 0.05f * sin(a * 3 + phase * 2 + t * 0.6f)) * (1 - inn * 0.86f * s) +
                    OrbField.across[i] * (0.008f + 0.020f * fray * fray) * (1 - 0.4f * s * inn)
                val px = cos(a) * rad
                val py = sin(a * 2 + phase) * 0.10f * rad + OrbField.lift[i] * (0.006f + 0.03f * fluff * fluff)
                val pz = sin(a) * rad
                val y1 = py * c1 - pz * s1
                val z = py * s1 + pz * c1
                val x = px * c2 - y1 * s2; val y = px * s2 + y1 * c2
                val shine = sin(PI.toFloat() * s).coerceAtLeast(0f).pow(0.7f) * (0.20f + 0.55f * ((z + 1) / 2).coerceIn(0f, 1f))
                val shade = (shine / 0.75f * SHADES).toInt().coerceIn(0, SHADES - 1)
                val at = silkCounts[shade]
                silk[shade][at] = cx + x * r; silk[shade][at + 1] = cy + y * r
                silkCounts[shade] = at + 2
            }
        }
        light.style = Paint.Style.STROKE
        for (s in 0 until SHADES) {
            val a = (s + 0.6f) / SHADES * 0.75f * p[DUST] * p[SILK]
            light.strokeWidth = unit * 0.030f
            ink(accent, a * 0.05f)
            c.drawPoints(silk[s], 0, silkCounts[s], light)
            light.strokeWidth = unit * 0.0058f
            ink(bright, a * 0.70f)
            c.drawPoints(silk[s], 0, silkCounts[s], light)
        }
    }
}

/**
 * The core: a luminous sphere of dust and light. It breathes when ready, ripples with the voice, draws
 * its filaments inward to think, pulses to speak and sends one arc around itself to work. Every change
 * glides from wherever it is. With motion off, the same shapes stand still.
 */
@Composable
fun Orb(state: OrbState, accent: Color, modifier: Modifier = Modifier, level: Float = 0f) {
    val ctx = LocalContext.current
    val reduced = remember {
        android.provider.Settings.Global.getFloat(ctx.contentResolver, android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
    val life by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val running = !reduced && life.isAtLeast(Lifecycle.State.RESUMED)
    val veils by produceState(OrbField.veilsNow) { value = withContext(Dispatchers.Default) { OrbField.veils } }
    // when they come late they grow in, they do not pop
    val veiled by animateFloatAsState(if (veils == null) 0f else 1f, tween(600), label = "veils")
    val wanted by rememberUpdatedState(state)
    val voice by rememberUpdatedState(level.coerceIn(0f, 1f))
    val painter = remember { OrbPainter() }
    val now = remember { pose(state) }
    // Phases are integrated, not computed from time, so a change of speed never makes anything jump.
    var time by remember { mutableFloatStateOf(STILL_TIME) }
    var turn by remember { mutableFloatStateOf(STILL_TURN) }
    var heard by remember { mutableFloatStateOf(0f) }
    var settled by remember { mutableFloatStateOf(0f) }

    LaunchedEffect(running) {
        if (!running) return@LaunchedEffect
        var last = 0L
        var speed = 0.16f
        while (true) {
            withFrameNanos { stamp ->
                val calm = wanted == OrbState.Ready || wanted == OrbState.Stopped || wanted == OrbState.Offline
                // a resting core redraws at 30 frames a second, a busy or changing one at the display rate
                if (last == 0L) last = stamp
                else if (!calm || settled < 1f || stamp - last >= 32_000_000L) {
                    val dt = ((stamp - last) / 1_000_000_000f).coerceAtMost(0.05f)
                    last = stamp
                    val target = POSES[wanted.ordinal]
                    val pull = 1 - exp(-dt * 7f)
                    var gap = 0f
                    for (i in 0 until PARTS) { now[i] += (target[i] - now[i]) * pull; gap = maxOf(gap, kotlin.math.abs(target[i] - now[i])) }
                    settled = if (gap < 0.01f) 1f else 0f
                    heard += (voice - heard) * (1 - exp(-dt * 16f))
                    speed += (when (wanted) { OrbState.Listening -> 0.30f; OrbState.Thinking -> 0.95f; OrbState.Speaking -> 0.34f; OrbState.Working -> 0.24f; OrbState.Ready -> 0.16f; else -> 0f } - speed) * pull
                    turn += dt * speed
                    if (wanted != OrbState.Stopped && wanted != OrbState.Offline || settled < 1f) time += dt
                }
            }
        }
    }

    Canvas(modifier.fillMaxSize()) {
        val still = !running
        if (still) POSES[state.ordinal].copyInto(now)
        drawIntoCanvas { c ->
            painter.draw(
                c.nativeCanvas, size.width, size.height, 1.dp.toPx(), accent, now, veils, veiled,
                if (still) STILL_LEVEL else heard, time, turn, fine = size.minDimension > 150.dp.toPx(),
            )
        }
    }
}
