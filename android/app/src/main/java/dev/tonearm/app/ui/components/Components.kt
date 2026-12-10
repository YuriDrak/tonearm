package dev.tonearm.app.ui.components

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.tonearm.app.rememberArt
import dev.tonearm.app.ui.theme.LocalExtraType
import dev.tonearm.app.ui.theme.LocalReducedMotion
import dev.tonearm.app.ui.theme.Radius
import dev.tonearm.app.ui.theme.ScallopShape
import dev.tonearm.app.ui.theme.SeatShape
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TIcons
import uniffi.tonearm_ffi.Core

/** The core, for art lookups; null in previews. */
val LocalCore = staticCompositionLocalOf<Core?> { null }

// ---- art -------------------------------------------------------------------

/** What a cover belongs to, for the art lookup and the placeholder glyph. */
sealed interface ArtRef {
    data class Album(val id: Long) : ArtRef
    data object Current : ArtRef
}

/**
 * A cover in `shape` at `size` (or filling its width when size is null),
 * with a tonal placeholder and glyph while loading or when there is none.
 */
@Composable
fun Cover(
    ref: ArtRef?,
    modifier: Modifier = Modifier,
    size: Dp? = null,
    shape: Shape = RoundedCornerShape(Radius.sm),
    placeholder: ImageVector = TIcons.Album,
    key: Any? = ref,
) {
    val core = LocalCore.current
    val px = with(LocalDensity.current) { (size ?: 320.dp).roundToPx() }.coerceAtLeast(64)
    val request = (px / 64 + 1) * 64 // bucket sizes so the cache is shared
    val bitmap = rememberArt(if (core == null) null else key, request) {
        when (ref) {
            is ArtRef.Album -> core?.albumArt(ref.id, request.toUInt())
            ArtRef.Current -> core?.currentArt(request.toUInt())
            null -> null
        }
    }
    val m = (if (size != null) modifier.size(size) else modifier.fillMaxWidth().aspectRatio(1f)).clip(shape)
    if (bitmap != null) {
        Image(bitmap.asImageBitmap(), contentDescription = null, contentScale = ContentScale.Crop, modifier = m)
    } else {
        Box(m.background(MaterialTheme.colorScheme.surfaceContainerHigh), contentAlignment = Alignment.Center) {
            Icon(
                placeholder, contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.6f),
                modifier = Modifier.fillMaxSize(0.4f),
            )
        }
    }
}

// ---- headers ---------------------------------------------------------------

@Composable
fun Eyebrow(text: String, modifier: Modifier = Modifier, color: Color = MaterialTheme.colorScheme.onSurfaceVariant) {
    Text(
        text.uppercase(), style = LocalExtraType.current.eyebrow, color = color,
        modifier = modifier.semantics { heading() },
    )
}

@Composable
fun SectionHeader(title: String, modifier: Modifier = Modifier, action: (@Composable () -> Unit)? = null) {
    Row(
        modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = Space.lg),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            title, style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.weight(1f).semantics { heading() },
        )
        action?.invoke()
    }
}

// ---- states ----------------------------------------------------------------

/**
 * The Expressive loading indicator, built on our scallop: the shape turns
 * and its lobes morph between 6 and 9. Still under reduced motion.
 */
@Composable
fun LoadingIndicator(modifier: Modifier = Modifier, size: Dp = 48.dp, label: String = "Loading") {
    val reduced = LocalReducedMotion.current
    val t = rememberInfiniteTransition(label = "loading")
    val turn by t.animateFloat(
        0f, if (reduced) 0f else 6.2832f,
        infiniteRepeatable(tween(1600, easing = LinearEasing)), label = "turn",
    )
    val lobes by t.animateFloat(
        6f, if (reduced) 6f else 9f,
        infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "lobes",
    )
    Box(
        modifier
            .size(size)
            .semantics { contentDescription(label) }
            .graphicsLayer { rotationZ = Math.toDegrees(turn.toDouble()).toFloat() }
            .clip(ScallopShape(lobes, 0.12f))
            .background(MaterialTheme.colorScheme.primary),
    )
}

private fun androidx.compose.ui.semantics.SemanticsPropertyReceiver.contentDescription(s: String) {
    this.contentDescription = s
}

/** Skeleton rows in the shape of the final list. */
@Composable
fun SkeletonList(modifier: Modifier = Modifier, rows: Int = 8, cover: Boolean = true) {
    val reduced = LocalReducedMotion.current
    val t = rememberInfiniteTransition(label = "skeleton")
    val a by t.animateFloat(0.5f, if (reduced) 0.5f else 1f, infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "a")
    val fill = MaterialTheme.colorScheme.surfaceContainerHigh
    Column(modifier.fillMaxWidth().semantics { contentDescription("Loading") }) {
        repeat(rows) { i ->
            Row(
                Modifier.fillMaxWidth().height(72.dp).padding(horizontal = Space.lg).graphicsLayer { alpha = a },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (cover) {
                    Box(Modifier.size(56.dp).clip(RoundedCornerShape(Radius.sm)).background(fill))
                    Spacer(Modifier.width(Space.lg))
                }
                Column(verticalArrangement = Arrangement.spacedBy(Space.sm)) {
                    Box(Modifier.height(14.dp).width((140 + (i * 37) % 90).dp).clip(CircleShape).background(fill))
                    Box(Modifier.height(10.dp).width((90 + (i * 53) % 70).dp).clip(CircleShape).background(fill))
                }
            }
        }
    }
}

/** A centred message with a scallop seat, one sentence and one action. */
@Composable
fun MessageState(
    icon: ImageVector,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    action: String? = null,
    onAction: () -> Unit = {},
    error: Boolean = false,
) {
    val seat = if (error) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.secondaryContainer
    val onSeat = if (error) MaterialTheme.colorScheme.onErrorContainer else MaterialTheme.colorScheme.onSecondaryContainer
    Column(
        modifier.fillMaxWidth().padding(Space.xl).semantics(mergeDescendants = true) {
            if (error) liveRegion = LiveRegionMode.Polite
        },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(Space.md),
    ) {
        Box(Modifier.size(96.dp).clip(SeatShape).background(seat), contentAlignment = Alignment.Center) {
            Icon(icon, contentDescription = null, tint = onSeat, modifier = Modifier.size(40.dp))
        }
        Text(title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
        Text(
            body, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center,
            color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.widthIn(max = 360.dp),
        )
        if (action != null) {
            Spacer(Modifier.height(Space.xs))
            Button(onClick = onAction) { Text(action) }
        }
    }
}

@Composable
fun ErrorState(message: String, onRetry: () -> Unit, modifier: Modifier = Modifier, what: String = "this") {
    MessageState(
        TIcons.Warning, "Couldn't load $what", "$message. Check that the server is on, then try again.",
        modifier, action = "Try again", onAction = onRetry, error = true,
    )
}

/** Slim banner: cached content stays visible below it. */
@Composable
fun OfflineBanner(modifier: Modifier = Modifier) {
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = RoundedCornerShape(Radius.lg),
        modifier = modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.sm)
            .semantics { liveRegion = LiveRegionMode.Polite },
    ) {
        Row(Modifier.padding(horizontal = Space.lg, vertical = Space.md), verticalAlignment = Alignment.CenterVertically) {
            Icon(TIcons.CloudOff, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.width(Space.md))
            Text(
                "You're offline. Music already on this phone still plays.",
                style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

// ---- rows ------------------------------------------------------------------

/** "1 track", "2 tracks". */
fun count(n: Number, noun: String): String = "$n $noun" + if (n.toLong() == 1L) "" else "s"

/** Formats milliseconds as m:ss or h:mm:ss. */
fun fmtTime(ms: ULong): String {
    val s = (ms / 1000uL).toLong()
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, (s / 60) % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

/** Spoken form for TalkBack: "3 minutes 5 seconds". */
fun spokenTime(ms: ULong): String {
    val s = (ms / 1000uL).toLong()
    val parts = buildList {
        if (s >= 3600) add("${s / 3600} hour" + if (s / 3600 == 1L) "" else "s")
        if ((s / 60) % 60 > 0) add("${(s / 60) % 60} minute" + if ((s / 60) % 60 == 1L) "" else "s")
        add("${s % 60} second" + if (s % 60 == 1L) "" else "s")
    }
    return parts.joinToString(" ")
}

/**
 * A list row: leading slot, headline, supporting line, trailing slot. One
 * height per list; text wraps at large font sizes instead of clipping.
 */
@Composable
fun ListRow(
    headline: String,
    supporting: String?,
    modifier: Modifier = Modifier,
    selected: Boolean = false,
    onClick: (() -> Unit)? = null,
    leading: (@Composable () -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
    supportingLines: Int = 1,
) {
    val bg = if (selected) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = if (supporting != null) 72.dp else 56.dp)
            .background(bg)
            .then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
            .padding(horizontal = Space.lg, vertical = Space.sm)
            .semantics(mergeDescendants = true) {},
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (leading != null) {
            leading()
            Spacer(Modifier.width(Space.lg))
        }
        Column(Modifier.weight(1f)) {
            Text(
                headline, style = MaterialTheme.typography.bodyLarge, maxLines = 2, overflow = TextOverflow.Ellipsis,
                color = if (selected) MaterialTheme.colorScheme.onSecondaryContainer else MaterialTheme.colorScheme.onSurface,
            )
            if (!supporting.isNullOrEmpty()) {
                Text(
                    supporting, style = MaterialTheme.typography.bodyMedium, maxLines = supportingLines, overflow = TextOverflow.Ellipsis,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (trailing != null) {
            Spacer(Modifier.width(Space.sm))
            trailing()
        }
    }
}

/** Trailing time in tabular figures. */
@Composable
fun TimeText(ms: ULong) {
    Text(fmtTime(ms), style = LocalExtraType.current.numeric, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/** An album in a grid: cover, title, artist. */
@Composable
fun AlbumTile(id: Long, title: String, artist: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Column(
        modifier
            .clip(RoundedCornerShape(Radius.lg))
            .clickable(onClick = onClick)
            .padding(Space.sm)
            .semantics(mergeDescendants = true) {},
    ) {
        Cover(ArtRef.Album(id), shape = RoundedCornerShape(Radius.md))
        Spacer(Modifier.height(Space.sm))
        Text(title, style = MaterialTheme.typography.titleSmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
        Text(
            artist, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** A text button sized to 48 dp for secondary actions in headers. */
@Composable
fun HeaderAction(text: String, onClick: () -> Unit) {
    TextButton(onClick = onClick, contentPadding = PaddingValues(horizontal = Space.md)) { Text(text) }
}
