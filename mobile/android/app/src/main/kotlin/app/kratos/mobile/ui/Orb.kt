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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt

private const val N = 260
private object Sphere {
    val sx = FloatArray(N)
    val sy = FloatArray(N)
    val sz = FloatArray(N)
    val ph = FloatArray(N)

    init {
        val ga = (PI * (3 - sqrt(5.0))).toFloat()
        for (i in 0 until N) {
            val y = 1f - 2f * (i + 0.5f) / N
            val r = sqrt(1f - y * y)
            sx[i] = cos(ga * i) * r; sy[i] = y; sz[i] = sin(ga * i) * r
            ph[i] = ((i * 7919) % 100) / 100f
        }
    }
}

/** The living reactor orb: a particle sphere. Idle drifts, listening breathes, thinking spins, speaking pulses. */
@Composable
fun Orb(state: OrbState, accent: Color, modifier: Modifier = Modifier) {
    val ctx = LocalContext.current
    val reduced = remember {
        android.provider.Settings.Global.getFloat(ctx.contentResolver, android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
    val resumed by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val running = !reduced && resumed.isAtLeast(Lifecycle.State.RESUMED)
    var t by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(running) {
        if (!running) return@LaunchedEffect
        var last = 0L
        while (true) {
            androidx.compose.runtime.withFrameNanos { n ->
                if (last != 0L) t += ((n - last) / 1_000_000_000f).coerceAtMost(0.05f)
                last = n
            }
        }
    }
    val dur = if (reduced) 0 else 450
    val spin by animateFloatAsState(when (state) { OrbState.Idle -> 0.18f; OrbState.Listening -> 0.35f; OrbState.Thinking -> 1.6f; OrbState.Speaking -> 0.5f }, tween(dur), label = "spin")
    val amp by animateFloatAsState(when (state) { OrbState.Idle -> 0.02f; OrbState.Listening -> 0.07f; OrbState.Thinking -> 0.05f; OrbState.Speaking -> 0.10f }, tween(dur, easing = FastOutSlowInEasing), label = "amp")
    val glow by animateFloatAsState(when (state) { OrbState.Idle -> 0.16f; OrbState.Listening -> 0.30f; OrbState.Thinking -> 0.24f; OrbState.Speaking -> 0.36f }, tween(dur), label = "glow")
    val label = when (state) { OrbState.Idle -> "KRATOS, idle"; OrbState.Listening -> "KRATOS, listening"; OrbState.Thinking -> "KRATOS, thinking"; OrbState.Speaking -> "KRATOS, speaking" }

    Canvas(modifier.fillMaxSize().semantics { contentDescription = label }) {
        val c = Offset(size.width / 2, size.height / 2)
        val base = minOf(size.width, size.height) * 0.36f
        val pulse = 1f + amp * sin(t * (if (state == OrbState.Speaking) 9f else 2.2f))
        val rad = base * pulse
        drawCircle(Brush.radialGradient(listOf(accent.copy(alpha = glow), Color.Transparent), c, rad * 1.9f), rad * 1.9f, c)
        drawCircle(accent.copy(alpha = 0.22f), rad * 1.02f, c, style = Stroke(1.2f))
        val a = t * spin
        val ca = cos(a); val sa = sin(a)
        val tilt = 0.38f
        val ct = cos(tilt); val st = sin(tilt)
        val sx = Sphere.sx; val sy = Sphere.sy; val sz = Sphere.sz; val ph = Sphere.ph
        for (i in 0 until N) {
            val x1 = sx[i] * ca + sz[i] * sa
            val z1 = -sx[i] * sa + sz[i] * ca
            val y2 = sy[i] * ct - z1 * st
            val z2 = sy[i] * st + z1 * ct
            val shimmer = if (state == OrbState.Thinking || state == OrbState.Listening) 1f + 0.07f * sin(t * 3f + ph[i] * 6.28f) else 1f
            val k = rad * shimmer / (1f + 0.25f * (1f - z2))   // mild perspective
            val depth = (z2 + 1f) / 2f
            val al = (0.18f + 0.82f * depth) * (0.55f + 0.45f * (if (reduced) 1f else 0.5f + 0.5f * sin(t * 1.7f + ph[i] * 6.28f)))
            drawCircle(accent.copy(alpha = al.coerceIn(0.05f, 1f)), (1.1f + 1.9f * depth) * density / 2.4f, Offset(c.x + x1 * k, c.y + y2 * k))
        }
        drawCircle(accent.copy(alpha = 0.9f), rad * 0.035f, c)
    }
}
