package dev.tonearm.app.ui.theme

import android.graphics.Bitmap
import android.os.Build
import android.provider.Settings
import android.view.HapticFeedbackConstants
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

// ---- spacing ---------------------------------------------------------------

/** The spacing scale (4 dp base). Screens use these, never raw numbers. */
object Space {
    val xs: Dp = 4.dp
    val sm: Dp = 8.dp
    val md: Dp = 12.dp
    val lg: Dp = 16.dp
    val xl: Dp = 24.dp
    val xxl: Dp = 32.dp
    val hero: Dp = 48.dp
    /** Height reserved under lists for the mini player. */
    val miniPlayer: Dp = 80.dp
}

// ---- shape -----------------------------------------------------------------

object Radius {
    val xs: Dp = 4.dp
    val sm: Dp = 8.dp
    val md: Dp = 12.dp
    val lg: Dp = 16.dp
    val xl: Dp = 28.dp
}

val TonearmShapes = Shapes(
    extraSmall = RoundedCornerShape(Radius.xs),
    small = RoundedCornerShape(Radius.sm),
    medium = RoundedCornerShape(Radius.md),
    large = RoundedCornerShape(Radius.lg),
    extraLarge = RoundedCornerShape(Radius.xl),
)

// ---- type ------------------------------------------------------------------

/** Serif for the one display title per screen; everything else is the system sans. */
val DisplayFamily: FontFamily = FontFamily.Serif

private fun tonearmTypography(): Typography {
    val base = Typography()
    fun TextStyle.w(w: Int) = copy(fontWeight = FontWeight(w))
    return base.copy(
        displaySmall = base.displaySmall.copy(fontFamily = DisplayFamily, fontWeight = FontWeight.Medium),
        headlineLarge = base.headlineLarge.copy(fontFamily = DisplayFamily, fontWeight = FontWeight.Medium),
        headlineMedium = base.headlineMedium.copy(fontFamily = DisplayFamily, fontWeight = FontWeight.Medium),
        headlineSmall = base.headlineSmall.w(600),
        titleLarge = base.titleLarge.w(600),
        titleMedium = base.titleMedium.w(600),
        labelLarge = base.labelLarge.w(600),
        labelMedium = base.labelMedium.w(600),
    )
}

/** Styles beyond Material's 15 roles. */
@Immutable
data class ExtraType(
    /** Tabular figures for times, gains, frequencies and counts. */
    val numeric: TextStyle,
    /** The big value of a tool screen (speed, a gain). */
    val numericLarge: TextStyle,
    /** Uppercase group header ("RECENTLY ADDED"). */
    val eyebrow: TextStyle,
)

private fun extraType(t: Typography) = ExtraType(
    numeric = t.labelLarge.copy(fontFeatureSettings = "tnum"),
    numericLarge = t.displayMedium.copy(fontFeatureSettings = "tnum", fontWeight = FontWeight.SemiBold),
    eyebrow = t.labelSmall.copy(fontWeight = FontWeight.SemiBold, letterSpacing = 0.8.sp),
)

val LocalExtraType = staticCompositionLocalOf { extraType(Typography()) }

// ---- colour ----------------------------------------------------------------

/** A Material scheme from the palette generator's roles. */
fun schemeOf(seed: Palette.Seed, dark: Boolean): ColorScheme {
    val r = Palette.roles(seed, dark)
    fun c(name: String) = Color(r.getValue(name))
    val base = if (dark) androidx.compose.material3.darkColorScheme() else androidx.compose.material3.lightColorScheme()
    return base.copy(
        primary = c("primary"), onPrimary = c("onPrimary"),
        primaryContainer = c("primaryContainer"), onPrimaryContainer = c("onPrimaryContainer"),
        inversePrimary = c("inversePrimary"),
        secondary = c("secondary"), onSecondary = c("onSecondary"),
        secondaryContainer = c("secondaryContainer"), onSecondaryContainer = c("onSecondaryContainer"),
        tertiary = c("tertiary"), onTertiary = c("onTertiary"),
        tertiaryContainer = c("tertiaryContainer"), onTertiaryContainer = c("onTertiaryContainer"),
        error = c("error"), onError = c("onError"),
        errorContainer = c("errorContainer"), onErrorContainer = c("onErrorContainer"),
        background = c("background"), onBackground = c("onBackground"),
        surface = c("surface"), onSurface = c("onSurface"),
        surfaceVariant = c("surfaceVariant"), onSurfaceVariant = c("onSurfaceVariant"),
        surfaceTint = c("surfaceTint"),
        inverseSurface = c("inverseSurface"), inverseOnSurface = c("inverseOnSurface"),
        outline = c("outline"), outlineVariant = c("outlineVariant"), scrim = c("scrim"),
        surfaceBright = c("surfaceBright"), surfaceDim = c("surfaceDim"),
        surfaceContainer = c("surfaceContainer"), surfaceContainerHigh = c("surfaceContainerHigh"),
        surfaceContainerHighest = c("surfaceContainerHighest"), surfaceContainerLow = c("surfaceContainerLow"),
        surfaceContainerLowest = c("surfaceContainerLowest"),
    )
}

/** Theme choices stored in the app's preferences. */
enum class ThemeMode { System, Light, Dark }

@Immutable
data class Appearance(val mode: ThemeMode = ThemeMode.System, val dynamicColor: Boolean = true)

val LocalAppearance = staticCompositionLocalOf { Appearance() }

@Composable
fun isDark(): Boolean = when (LocalAppearance.current.mode) {
    ThemeMode.System -> isSystemInDarkTheme()
    ThemeMode.Light -> false
    ThemeMode.Dark -> true
}

// ---- motion ----------------------------------------------------------------

/** True when the user turned animations off ("Remove animations"). */
val LocalReducedMotion = staticCompositionLocalOf { false }

@Composable
private fun systemReducedMotion(): Boolean {
    if (LocalInspectionMode.current) return false
    val context = LocalContext.current
    return remember {
        Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}

/** How lively motion is: browsing and Now Playing vs utilities. */
enum class Motion { Expressive, Standard }

/**
 * Motion tokens. Material 3 Expressive's motion scheme is internal in the
 * stable material3 1.4, so the same springs live here (docs/android-ui.md §8):
 * spatial springs may overshoot (expressive) or not (standard); effects
 * springs never do.
 */
@Immutable
data class MotionTokens(val spatialDamping: Float, val spatialStiffness: Float) {
    companion object {
        val Expressive = MotionTokens(0.8f, 380f)
        val Standard = MotionTokens(0.9f, 700f)
    }
}

val LocalMotion = staticCompositionLocalOf { MotionTokens.Expressive }

/** A spatial spec (position, size, shape), or a snap under reduced motion. */
@Composable
fun <T> spatial(fast: Boolean = false): FiniteAnimationSpec<T> {
    if (LocalReducedMotion.current) return snap()
    val m = LocalMotion.current
    return if (fast) spring(m.spatialDamping * 0.75f, m.spatialStiffness * 2f) else spring(m.spatialDamping, m.spatialStiffness)
}

@Composable
fun <T> slowSpatial(): FiniteAnimationSpec<T> {
    if (LocalReducedMotion.current) return snap()
    val m = LocalMotion.current
    return spring(m.spatialDamping, m.spatialStiffness / 2f)
}

/** An effects spec (colour, opacity): never overshoots; still runs under reduced motion. */
@Composable
fun <T> effects(fast: Boolean = false): FiniteAnimationSpec<T> = spring(1f, if (fast) 3800f else 1600f)

// ---- haptics ---------------------------------------------------------------

/** Haptics for detents and outcomes, not ordinary taps. */
class Haptics(private val view: android.view.View) {
    fun tick() = view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
    fun confirm() = view.performHapticFeedback(
        if (Build.VERSION.SDK_INT >= 30) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.CONTEXT_CLICK,
    )
    fun reject() = view.performHapticFeedback(
        if (Build.VERSION.SDK_INT >= 30) HapticFeedbackConstants.REJECT else HapticFeedbackConstants.LONG_PRESS,
    )
    fun pickUp() = view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
}

@Composable
fun rememberHaptics(): Haptics {
    val view = LocalView.current
    return remember(view) { Haptics(view) }
}

// ---- themes ----------------------------------------------------------------

/**
 * The app theme: dynamic colour on Android 12+ unless turned off, the amber
 * brand scheme otherwise.
 */
@Composable
fun TonearmTheme(
    appearance: Appearance = Appearance(),
    motion: Motion = Motion.Expressive,
    content: @Composable () -> Unit,
) {
    CompositionLocalProvider(LocalAppearance provides appearance) {
        val dark = isDark()
        val context = LocalContext.current
        val scheme = remember(dark, appearance.dynamicColor) {
            if (appearance.dynamicColor && Build.VERSION.SDK_INT >= 31) {
                if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
            } else {
                schemeOf(Palette.Brand, dark)
            }
        }
        Themed(scheme, motion, content)
    }
}

@Composable
private fun Themed(scheme: ColorScheme, motion: Motion, content: @Composable () -> Unit) {
    val typography = remember { tonearmTypography() }
    val reduced = systemReducedMotion()
    MaterialTheme(colorScheme = scheme, shapes = TonearmShapes, typography = typography) {
        CompositionLocalProvider(
            LocalExtraType provides remember(typography) { extraType(typography) },
            LocalReducedMotion provides reduced,
            LocalMotion provides if (motion == Motion.Expressive) MotionTokens.Expressive else MotionTokens.Standard,
            content = content,
        )
    }
}

/** Switches the motion scheme for a subtree (Sound and Settings use Standard). */
@Composable
fun MotionTheme(motion: Motion, content: @Composable () -> Unit) {
    Themed(MaterialTheme.colorScheme, motion, content)
}

/**
 * Wraps `content` in a scheme derived from `art` (Now Playing, album
 * headers). Colours spring to the new scheme with an effects spec; without
 * art (or for greyscale art) the surrounding scheme stays.
 */
@Composable
fun ArtTheme(art: Bitmap?, content: @Composable () -> Unit) {
    val dark = isDark()
    val outer = MaterialTheme.colorScheme
    val seed by produceState<Palette.Seed?>(null, art) {
        value = art?.let { b -> withContext(Dispatchers.Default) { seedOf(b) } }
    }
    val target = remember(seed, dark, outer) { seed?.let { schemeOf(it, dark) } ?: outer }
    val spec: AnimationSpec<Color> = effects()
    @Composable
    fun anim(c: Color) = animateColorAsState(c, spec, label = "art").value
    val animated = target.copy(
        primary = anim(target.primary), onPrimary = anim(target.onPrimary),
        primaryContainer = anim(target.primaryContainer), onPrimaryContainer = anim(target.onPrimaryContainer),
        secondary = anim(target.secondary), onSecondary = anim(target.onSecondary),
        secondaryContainer = anim(target.secondaryContainer), onSecondaryContainer = anim(target.onSecondaryContainer),
        tertiary = anim(target.tertiary),
        surface = anim(target.surface), onSurface = anim(target.onSurface),
        onSurfaceVariant = anim(target.onSurfaceVariant),
        surfaceContainer = anim(target.surfaceContainer),
        surfaceContainerLow = anim(target.surfaceContainerLow),
        surfaceContainerHigh = anim(target.surfaceContainerHigh),
        surfaceContainerHighest = anim(target.surfaceContainerHighest),
    )
    MaterialTheme(colorScheme = animated, shapes = MaterialTheme.shapes, typography = MaterialTheme.typography, content = content)
}

/** Seed of a bitmap from a 24×24 reduction; the brand seed for greyscale art. */
fun seedOf(bitmap: Bitmap): Palette.Seed {
    val small = Bitmap.createScaledBitmap(bitmap.copy(Bitmap.Config.ARGB_8888, false), 24, 24, true)
    val px = IntArray(24 * 24)
    small.getPixels(px, 0, 24, 0, 0, 24, 24)
    return Palette.seedOfPixels(px) ?: Palette.Seed(Palette.Brand.hue, 0.03)
}
