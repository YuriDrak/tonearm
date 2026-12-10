package dev.tonearm.app.ui.theme

import kotlin.math.PI
import kotlin.math.atan2
import kotlin.math.cbrt
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.sin

/**
 * Tonal palettes without a dependency: colours live in OKLab (perceptual
 * hue and chroma), and a *tone* is defined like Material's tone, by
 * luminance (CIE L*, 0 black … 100 white). Two tones 50 or more apart
 * therefore always contrast ≥ 4.5:1, whatever the hue, which is what keeps
 * art-derived schemes readable.
 *
 * Pure Kotlin on ARGB ints, so it is unit-tested on the JVM.
 */
object Palette {
    /** A hue (radians) and chroma in OKLCH. */
    data class Seed(val hue: Double, val chroma: Double)

    /** The brand seed: warm amber, used when there is no art and no dynamic colour. */
    val Brand: Seed = seedOf(0xFFB5651D.toInt())

    fun seedOf(argb: Int): Seed {
        val (_, a, b) = toOklab(argb)
        return Seed(atan2(b, a), hypot(a, b))
    }

    // ---- conversions ------------------------------------------------------

    private fun toLinear(c: Int): Double {
        val v = c / 255.0
        return if (v <= 0.04045) v / 12.92 else ((v + 0.055) / 1.055).pow(2.4)
    }

    private fun fromLinear(v: Double): Double =
        if (v <= 0.0031308) 12.92 * v else 1.055 * v.pow(1 / 2.4) - 0.055

    fun toOklab(argb: Int): Triple<Double, Double, Double> {
        val r = toLinear((argb shr 16) and 0xFF)
        val g = toLinear((argb shr 8) and 0xFF)
        val b = toLinear(argb and 0xFF)
        val l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
        val m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
        val s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
        return Triple(
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        )
    }

    /** Linear sRGB of an OKLCH colour, possibly out of gamut. */
    private fun linear(lightness: Double, hue: Double, chroma: Double): DoubleArray {
        val a = chroma * cos(hue)
        val b = chroma * sin(hue)
        val l = (lightness + 0.3963377774 * a + 0.2158037573 * b).pow(3)
        val m = (lightness - 0.1055613458 * a - 0.0638541728 * b).pow(3)
        val s = (lightness - 0.0894841775 * a - 1.2914855480 * b).pow(3)
        return doubleArrayOf(
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        )
    }

    private fun inGamut(c: DoubleArray) = c.all { it in -1e-6..1.000001 }

    private fun argb(c: DoubleArray): Int {
        fun ch(v: Double) = (fromLinear(v.coerceIn(0.0, 1.0)) * 255.0 + 0.5).toInt().coerceIn(0, 255)
        return (0xFF shl 24) or (ch(c[0]) shl 16) or (ch(c[1]) shl 8) or ch(c[2])
    }

    /** WCAG relative luminance (0–1). */
    fun luminance(argb: Int): Double {
        val r = toLinear((argb shr 16) and 0xFF)
        val g = toLinear((argb shr 8) and 0xFF)
        val b = toLinear(argb and 0xFF)
        return 0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fun contrast(a: Int, b: Int): Double {
        val la = luminance(a)
        val lb = luminance(b)
        return (maxOf(la, lb) + 0.05) / (minOf(la, lb) + 0.05)
    }

    /** CIE L* tone (0–100) → relative luminance. */
    private fun toneLuminance(tone: Double): Double {
        val t = tone.coerceIn(0.0, 100.0)
        return if (t > 8.0) ((t + 16.0) / 116.0).pow(3) else t / 903.2963
    }

    /**
     * The colour of `seed`'s hue at `tone`, with as much of `chroma` as the
     * sRGB gamut allows at that luminance.
     */
    fun tone(hue: Double, chroma: Double, tone: Double): Int {
        val target = toneLuminance(tone)
        if (tone >= 99.999) return 0xFFFFFFFF.toInt()
        if (tone <= 0.001) return 0xFF000000.toInt()
        var c = chroma
        repeat(24) {
            // Lightness giving the target luminance at this chroma.
            var lo = 0.0
            var hi = 1.0
            repeat(32) {
                val mid = (lo + hi) / 2
                val v = linear(mid, hue, c)
                val y = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
                if (y < target) lo = mid else hi = mid
            }
            val v = linear((lo + hi) / 2, hue, c)
            if (inGamut(v) || c < 1e-4) return argb(v)
            c *= 0.85
        }
        return argb(linear(0.5, hue, 0.0))
    }

    /** A tonal palette: one hue and chroma, any tone. */
    class Tonal(private val hue: Double, private val chroma: Double) {
        operator fun get(t: Int): Int = tone(hue, chroma, t.toDouble())
    }

    /** The palettes of a scheme, after Material's "tonal spot" recipe. */
    class Palettes(seed: Seed) {
        private val h = seed.hue
        val primary = Tonal(h, seed.chroma.coerceAtLeast(0.10))
        val secondary = Tonal(h, (seed.chroma / 3).coerceIn(0.02, 0.05))
        val tertiary = Tonal(h + PI / 3, 0.07)
        val neutral = Tonal(h, 0.010)
        val neutralVariant = Tonal(h, 0.022)
        val error = Tonal(0.47, 0.16) // ≈ 27°, a warm red
    }

    /** Every Material colour role, as ARGB, by role name. */
    fun roles(seed: Seed, dark: Boolean): Map<String, Int> {
        val p = Palettes(seed)
        fun pair(t: Tonal, base: String) = if (dark) {
            listOf(base to t[80], "on${base.cap()}" to t[20], "${base}Container" to t[30], "on${base.cap()}Container" to t[90])
        } else {
            listOf(base to t[40], "on${base.cap()}" to t[100], "${base}Container" to t[90], "on${base.cap()}Container" to t[10])
        }
        val n = p.neutral
        val nv = p.neutralVariant
        return buildMap {
            putAll(pair(p.primary, "primary"))
            putAll(pair(p.secondary, "secondary"))
            putAll(pair(p.tertiary, "tertiary"))
            putAll(pair(p.error, "error"))
            if (dark) {
                put("background", n[6]); put("onBackground", n[90])
                put("surface", n[6]); put("onSurface", n[90])
                put("surfaceVariant", nv[30]); put("onSurfaceVariant", nv[80])
                put("outline", nv[60]); put("outlineVariant", nv[30])
                put("inverseSurface", n[90]); put("inverseOnSurface", n[20])
                put("inversePrimary", p.primary[40])
                put("surfaceDim", n[6]); put("surfaceBright", n[24])
                put("surfaceContainerLowest", n[4]); put("surfaceContainerLow", n[10])
                put("surfaceContainer", n[12]); put("surfaceContainerHigh", n[17])
                put("surfaceContainerHighest", n[22])
                put("surfaceTint", p.primary[80])
            } else {
                put("background", n[98]); put("onBackground", n[10])
                put("surface", n[98]); put("onSurface", n[10])
                put("surfaceVariant", nv[90]); put("onSurfaceVariant", nv[30])
                put("outline", nv[50]); put("outlineVariant", nv[80])
                put("inverseSurface", n[20]); put("inverseOnSurface", n[95])
                put("inversePrimary", p.primary[80])
                put("surfaceDim", n[87]); put("surfaceBright", n[98])
                put("surfaceContainerLowest", n[100]); put("surfaceContainerLow", n[96])
                put("surfaceContainer", n[94]); put("surfaceContainerHigh", n[92])
                put("surfaceContainerHighest", n[90])
                put("surfaceTint", p.primary[40])
            }
            put("scrim", 0xFF000000.toInt())
        }
    }

    private fun String.cap() = replaceFirstChar { it.uppercase() }

    /**
     * The seed of a picture, from its pixels (ARGB, any small size): the hue
     * holding the most chroma-weighted area, ignoring near-black, near-white
     * and grey pixels. `null` for a greyscale picture.
     */
    fun seedOfPixels(pixels: IntArray): Seed? {
        val buckets = 36
        val weight = DoubleArray(buckets)
        val sumA = DoubleArray(buckets)
        val sumB = DoubleArray(buckets)
        val sumC = DoubleArray(buckets)
        val count = IntArray(buckets)
        for (px in pixels) {
            if ((px ushr 24) < 128) continue
            val (l, a, b) = toOklab(px)
            val c = hypot(a, b)
            if (l < 0.18 || l > 0.96 || c < 0.035) continue
            var h = atan2(b, a)
            if (h < 0) h += 2 * PI
            val i = ((h / (2 * PI)) * buckets).toInt().coerceIn(0, buckets - 1)
            weight[i] += c * c
            sumA[i] += a
            sumB[i] += b
            sumC[i] += c
            count[i]++
        }
        // Smooth over neighbouring buckets so one hue split across two wins.
        var best = -1
        var bestScore = 0.0
        for (i in 0 until buckets) {
            val s = weight[i] + 0.5 * (weight[(i + 1) % buckets] + weight[(i + buckets - 1) % buckets])
            if (s > bestScore) {
                bestScore = s
                best = i
            }
        }
        if (best < 0 || count[best] < pixels.size / 50) return null
        return Seed(atan2(sumB[best], sumA[best]), sumC[best] / count[best])
    }
}
