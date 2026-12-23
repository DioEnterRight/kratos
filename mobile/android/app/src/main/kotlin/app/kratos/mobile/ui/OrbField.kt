package app.kratos.mobile.ui

import android.graphics.Bitmap
import java.nio.ByteBuffer
import java.util.Random
import kotlin.math.abs
import kotlin.math.cbrt
import kotlin.math.floor
import kotlin.math.pow
import kotlin.math.sqrt

/**
 * What the core is made of, worked out once per process: loose dust that moves point by point, three
 * filaments of fine silk, and two veils of finer grain that are baked into small alpha pictures.
 */
internal object OrbField {
    const val DUST = 1700
    const val SILK = 520
    const val FILAMENTS = 3

    val x = FloatArray(DUST); val y = FloatArray(DUST); val z = FloatArray(DUST)
    /** 0..1 per grain: its size and its place in the shimmer. */
    val seed = FloatArray(DUST)
    /** The last grains sit outside the shell. */
    val corona = BooleanArray(DUST)

    /** Position along a filament, 0..1, and two offsets across it. */
    val along = FloatArray(SILK * FILAMENTS)
    val across = FloatArray(SILK * FILAMENTS)
    val lift = FloatArray(SILK * FILAMENTS)

    init {
        val r = Random(11)
        for (i in 0 until DUST) {
            var gx: Float; var gy: Float; var gz: Float; var n: Float
            do { gx = r.nextGaussian().toFloat(); gy = r.nextGaussian().toFloat(); gz = r.nextGaussian().toFloat(); n = sqrt(gx * gx + gy * gy + gz * gz) } while (n < 0.01f)
            val kind = r.nextFloat(); val q = r.nextFloat()
            val radius = when {
                kind < 0.46f -> 1f - 0.10f * q * q
                kind < 0.70f -> 0.25f + 0.70f * cbrt(q)
                else -> 0.985f + 0.24f * q.pow(2.4f)
            }
            x[i] = gx / n * radius; y[i] = gy / n * radius; z[i] = gz / n * radius
            seed[i] = r.nextFloat()
            corona[i] = radius > 1f
        }
        for (i in along.indices) { along[i] = r.nextFloat(); across[i] = r.nextGaussian().toFloat(); lift[i] = r.nextGaussian().toFloat() }
    }

    const val VEIL = 320
    private const val GRID = 32
    private val lattice by lazy { val r = Random(7); FloatArray(GRID * GRID * GRID) { r.nextFloat() } }

    private fun noise(px: Float, py: Float, pz: Float): Float {
        val g = lattice
        val fx = floor(px); val fy = floor(py); val fz = floor(pz)
        val x0 = fx.toInt() and 31; val y0 = fy.toInt() and 31; val z0 = fz.toInt() and 31
        val x1 = (x0 + 1) and 31; val y1 = (y0 + 1) and 31; val z1 = (z0 + 1) and 31
        var u = px - fx; var v = py - fy; var w = pz - fz
        u = u * u * (3 - 2 * u); v = v * v * (3 - 2 * v); w = w * w * (3 - 2 * w)
        fun at(a: Int, b: Int, c: Int) = g[(a * GRID + b) * GRID + c]
        fun mix(a: Float, b: Float, t: Float) = a + (b - a) * t
        return mix(
            mix(mix(at(x0, y0, z0), at(x1, y0, z0), u), mix(at(x0, y1, z0), at(x1, y1, z0), u), v),
            mix(mix(at(x0, y0, z1), at(x1, y0, z1), u), mix(at(x0, y1, z1), at(x1, y1, z1), u), v), w,
        )
    }

    /** Folded noise on the front of a sphere, thinned to threads and broken into grain. */
    private fun veil(off: Float, grainSeed: Long): Bitmap {
        val n = VEIL
        val grain = Random(grainSeed)
        val out = ByteArray(n * n)
        for (row in 0 until n) for (col in 0 until n) {
            val sx = (col + 0.5f) / n * 2 - 1; val sy = (row + 0.5f) / n * 2 - 1
            val g = grain.nextFloat()
            val r2 = sx * sx + sy * sy
            if (r2 >= 1f) continue
            val radius = sqrt(r2)
            var px = sx * 2.1f + off; var py = sy * 2.1f + off * 1.7f; val pz = sqrt(1 - r2) * 2.1f + off * 0.6f
            val wx = noise(px * 1.3f + 5, py * 1.3f, pz * 1.3f) - 0.5f
            val wy = noise(px * 1.3f, py * 1.3f + 9, pz * 1.3f) - 0.5f
            px += wx * 1.5f; py += wy * 1.5f
            var f = 0f; var amp = 0.5f; var freq = 1f
            repeat(4) {
                val fold = 1 - abs(2 * noise(px * freq, py * freq, pz * freq) - 1)
                f += amp * fold * fold
                amp *= 0.55f; freq *= 2.05f
            }
            f = ((f - 0.36f) / 0.62f).coerceIn(0f, 1f).pow(1.9f)
            val thin = 1 - 0.55f * ((radius - 0.5f) / 0.5f).coerceIn(0f, 1f)
            f = f * (0.40f + 0.95f * g.pow(2.2f)) + (0.05f + 0.55f * f) * ((g - 0.90f) / 0.10f).coerceIn(0f, 1f) * thin
            f *= ((1 - radius) / 0.06f).coerceIn(0f, 1f) * (0.35f + 0.65f * r2)
            out[row * n + col] = (f.coerceIn(0f, 1f) * 255).toInt().toByte()
        }
        val bmp = Bitmap.createBitmap(n, n, Bitmap.Config.ALPHA_8)
        // rows of an ALPHA_8 bitmap may be padded
        val padded = if (bmp.rowBytes == n) out else ByteArray(bmp.rowBytes * n).also { for (row in 0 until n) out.copyInto(it, row * bmp.rowBytes, row * n, row * n + n) }
        bmp.copyPixelsFromBuffer(ByteBuffer.wrap(padded))
        return bmp
    }

    /** Slow the first time (tens of milliseconds): call off the main thread. */
    val veils: Array<Bitmap> get() = baked.value
    private val baked = lazy { arrayOf(veil(3.1f, 31), veil(17.4f, 174)) }
    /** The same, only if they are ready. */
    val veilsNow: Array<Bitmap>? get() = if (baked.isInitialized()) baked.value else null
}
