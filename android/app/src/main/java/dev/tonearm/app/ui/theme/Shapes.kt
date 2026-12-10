package dev.tonearm.app.ui.theme

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

/**
 * A scalloped circle, `r(θ) = R · (1 + depth · cos(lobes · θ)) / (1 + depth)`:
 * the "cookie" shapes of Material 3 Expressive without graphics-shapes.
 * `depth` 0 is a circle; lobes and depth are floats so two scallops morph
 * by interpolation. `squareness` (0–1) blends toward a rounded square, which
 * is how the Now Playing cover breathes between paused and playing.
 * `rotation` is in radians.
 */
class ScallopShape(
    private val lobes: Float,
    private val depth: Float,
    private val squareness: Float = 0f,
    private val rotation: Float = 0f,
) : Shape {
    override fun createOutline(size: Size, layoutDirection: LayoutDirection, density: Density): Outline {
        val cx = size.width / 2
        val cy = size.height / 2
        val r = min(cx, cy)
        val steps = 180
        val path = Path()
        for (i in 0..steps) {
            val t = (i.toFloat() / steps) * 2f * PI.toFloat()
            val scallop = (1f + depth * cos(lobes * (t + rotation))) / (1f + depth)
            // Superellipse radius (n = 8) for the rounded-square end.
            val c = cos(t)
            val s = sin(t)
            val sq = 1f / Math.pow(
                Math.pow(kotlin.math.abs(c).toDouble(), 8.0) + Math.pow(kotlin.math.abs(s).toDouble(), 8.0),
                1.0 / 8.0,
            ).toFloat()
            val k = scallop * (1 - squareness) + sq * squareness
            val p = Offset(cx + r * k * c, cy + r * k * s)
            if (i == 0) path.moveTo(p.x, p.y) else path.lineTo(p.x, p.y)
        }
        path.close()
        return Outline.Generic(path)
    }

    override fun equals(other: Any?): Boolean =
        other is ScallopShape && other.lobes == lobes && other.depth == depth &&
            other.squareness == squareness && other.rotation == rotation

    override fun hashCode(): Int = listOf(lobes, depth, squareness, rotation).hashCode()
}

/** Artists: 8 soft lobes. */
val ArtistShape: Shape = ScallopShape(lobes = 8f, depth = 0.06f)

/** Seats for empty and error states: 9 lobes. */
val SeatShape: Shape = ScallopShape(lobes = 9f, depth = 0.08f)
