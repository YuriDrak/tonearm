package dev.tonearm.app.ui.theme

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2

class PaletteTest {
    private val pairs = listOf(
        "primary" to "onPrimary", "primaryContainer" to "onPrimaryContainer",
        "secondaryContainer" to "onSecondaryContainer", "tertiaryContainer" to "onTertiaryContainer",
        "errorContainer" to "onErrorContainer",
        "surface" to "onSurface", "surface" to "onSurfaceVariant",
        "surfaceContainerHighest" to "onSurface", "surfaceContainerHighest" to "onSurfaceVariant",
        "inverseSurface" to "inverseOnSurface",
    )

    /** Every text/background pair meets WCAG AA (4.5:1) for any seed hue, light and dark. */
    @Test
    fun schemesMeetContrastForEveryHue() {
        for (deg in 0 until 360 step 10) {
            for (chroma in listOf(0.02, 0.12, 0.3)) {
                val seed = Palette.Seed(deg * PI / 180, chroma)
                for (dark in listOf(false, true)) {
                    val r = Palette.roles(seed, dark)
                    for ((bg, fg) in pairs) {
                        val c = Palette.contrast(r.getValue(bg), r.getValue(fg))
                        assertTrue("$deg° c=$chroma dark=$dark $fg on $bg = $c", c >= 4.5)
                    }
                }
            }
        }
    }

    @Test
    fun toneIsLuminance() {
        val black = Palette.tone(1.0, 0.1, 0.0)
        val white = Palette.tone(1.0, 0.1, 100.0)
        assertEquals(0xFF000000.toInt(), black)
        assertEquals(0xFFFFFFFF.toInt(), white)
        // Tone 50 is mid-grey luminance (L* 50 ≈ Y 0.184) whatever the hue.
        for (deg in 0 until 360 step 30) {
            val y = Palette.luminance(Palette.tone(deg * PI / 180, 0.15, 50.0))
            assertEquals(0.184, y, 0.01)
        }
    }

    @Test
    fun seedOfPixelsFindsTheDominantHue() {
        val red = 0xFFC0302A.toInt()
        val grey = 0xFF808080.toInt()
        val px = IntArray(576) { if (it % 3 == 0) grey else red }
        val seed = Palette.seedOfPixels(px)!!
        val (_, a, b) = Palette.toOklab(red)
        assertTrue(abs(seed.hue - atan2(b, a)) < 0.1)
        assertNull(Palette.seedOfPixels(IntArray(576) { grey }))
    }

    @Test
    fun brandSeedIsAmber() {
        val deg = Palette.Brand.hue * 180 / PI
        assertTrue("hue $deg", deg in 40.0..80.0)
    }
}
