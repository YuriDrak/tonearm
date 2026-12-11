@file:OptIn(ExperimentalMaterial3Api::class)

package dev.tonearm.app.ui.screens

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.FilledTonalIconToggleButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import dev.tonearm.app.data.OutputRoute
import dev.tonearm.app.data.PlayerUi
import dev.tonearm.app.data.SleepTimer
import dev.tonearm.app.ui.components.ArtRef
import dev.tonearm.app.ui.components.Cover
import dev.tonearm.app.ui.components.Eyebrow
import dev.tonearm.app.ui.components.MessageState
import dev.tonearm.app.ui.components.fmtTime
import dev.tonearm.app.ui.components.spokenTime
import dev.tonearm.app.ui.theme.LocalExtraType
import dev.tonearm.app.ui.theme.LocalReducedMotion
import dev.tonearm.app.ui.theme.Radius
import dev.tonearm.app.ui.theme.ScallopShape
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TIcons
import dev.tonearm.app.ui.theme.rememberHaptics
import dev.tonearm.app.ui.theme.spatial
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Command
import uniffi.tonearm_ffi.QueueEntry
import uniffi.tonearm_ffi.RepeatMode
import kotlin.math.PI
import kotlin.math.sin

/** What Now Playing and the mini player can ask the app to do. */
class PlayerCallbacks(
    val send: (Command) -> Unit = {},
    val open: () -> Unit = {},
    val close: () -> Unit = {},
    val openSound: () -> Unit = {},
    val openDevices: () -> Unit = {},
    val setSleep: (SleepTimer.Mode) -> Unit = {},
    val saveQueue: (String) -> Unit = {},
    /** Moves the controlled device's playback to this phone. */
    val playHere: () -> Unit = {},
    /** Stops controlling the other device; the phone's own player is shown again. */
    val stopControlling: () -> Unit = {},
)

/**
 * Shown above the mini player while another device is controlled: the queue
 * and playback on screen belong to that device, not to this phone.
 */
@Composable
fun ControllingBar(device: String, cb: PlayerCallbacks, modifier: Modifier = Modifier) {
    Surface(
        color = MaterialTheme.colorScheme.tertiaryContainer,
        contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
        shape = RoundedCornerShape(Radius.lg),
        modifier = modifier.fillMaxWidth().padding(horizontal = Space.sm).semantics(mergeDescendants = false) {
            contentDescription = "Controlling $device. Playback and queue shown are on $device."
        },
    ) {
        Row(
            Modifier.padding(start = Space.lg, end = Space.xs).heightIn(min = 48.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(TIcons.Devices, contentDescription = null, modifier = Modifier.size(20.dp))
            Spacer(Modifier.width(Space.sm))
            Text(
                "Controlling $device", style = MaterialTheme.typography.labelLarge,
                maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
            )
            TextButton(onClick = cb.playHere) { Text("Play here") }
            TextButton(onClick = cb.stopControlling) { Text("Disconnect") }
        }
    }
}

private fun repeatNext(r: RepeatMode) = when (r) {
    RepeatMode.OFF -> RepeatMode.ALL
    RepeatMode.ALL -> RepeatMode.ONE
    RepeatMode.ONE -> RepeatMode.OFF
}

// ---- mini player -----------------------------------------------------------

@Composable
fun MiniPlayer(p: PlayerUi, cb: PlayerCallbacks, modifier: Modifier = Modifier, coverModifier: Modifier = Modifier) {
    if (!p.np.hasItem) return
    val progress = if (p.np.durationMs > 0uL) (p.np.positionMs.toFloat() / p.np.durationMs.toFloat()).coerceIn(0f, 1f) else 0f
    Surface(
        onClick = cb.open,
        color = MaterialTheme.colorScheme.secondaryContainer,
        shape = RoundedCornerShape(Radius.lg),
        modifier = modifier.fillMaxWidth().padding(horizontal = Space.sm).semantics {
            contentDescription = "Now playing: ${p.np.title} by ${p.np.artist}. Opens the player."
        },
    ) {
        Column {
            Row(Modifier.padding(Space.sm).heightIn(min = 56.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(coverModifier) { Cover(ArtRef.Current, size = 48.dp, key = p.np.title + p.np.album) }
                Spacer(Modifier.width(Space.md))
                Column(Modifier.weight(1f)) {
                    Text(p.np.title, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(
                        p.controlling?.let { "On $it · ${p.np.artist}" } ?: p.np.artist,
                        style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        color = MaterialTheme.colorScheme.onSecondaryContainer.copy(alpha = 0.8f),
                    )
                }
                IconButton(onClick = { cb.send(Command.Toggle) }, modifier = Modifier.size(48.dp)) {
                    Icon(if (p.np.playing) TIcons.Pause else TIcons.Play, contentDescription = if (p.np.playing) "Pause" else "Play")
                }
                IconButton(onClick = { cb.send(Command.Next) }, modifier = Modifier.size(48.dp)) {
                    Icon(TIcons.Next, contentDescription = "Next track")
                }
            }
            // Thin progress line along the bottom edge.
            val c = MaterialTheme.colorScheme.onSecondaryContainer
            Canvas(Modifier.fillMaxWidth().height(2.dp).padding(horizontal = Space.lg)) {
                drawLine(c.copy(alpha = 0.2f), Offset(0f, 0f), Offset(size.width, 0f), size.height)
                drawLine(c, Offset(0f, 0f), Offset(size.width * progress, 0f), size.height)
            }
            Spacer(Modifier.height(Space.xs))
        }
    }
}

// ---- groove seek bar -------------------------------------------------------

/**
 * The signature seek bar: the played part is a groove (a sine wave) while
 * playing and settles flat when paused; buffering animates dashes. Drag or
 * tap to seek; TalkBack sees an adjustable slider with spoken times.
 */
@Composable
fun GrooveSeekBar(
    positionMs: ULong,
    durationMs: ULong,
    playing: Boolean,
    buffering: Boolean,
    onSeek: (ULong) -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = rememberHaptics()
    var dragFraction by remember { mutableStateOf<Float?>(null) }
    val dur = durationMs.toFloat().coerceAtLeast(1f)
    val fraction = dragFraction ?: (positionMs.toFloat() / dur).coerceIn(0f, 1f)
    val reduced = LocalReducedMotion.current
    val amplitude by animateFloatAsState(if (playing && !reduced) 1f else 0f, spatial(), label = "amp")
    val t = rememberInfiniteTransition(label = "groove")
    val phase by t.animateFloat(
        0f, if (reduced) 0f else 2f * PI.toFloat(),
        infiniteRepeatable(tween(if (buffering) 700 else 1800, easing = LinearEasing)), label = "phase",
    )
    val active = MaterialTheme.colorScheme.primary
    val track = MaterialTheme.colorScheme.surfaceContainerHighest
    val shownMs = (fraction * dur).toULong()
    Column(modifier) {
        Canvas(
            Modifier
                .fillMaxWidth()
                .height(48.dp)
                .semantics {
                    contentDescription = "Position"
                    stateDescription = "${spokenTime(shownMs)} of ${spokenTime(durationMs)}"
                    progressBarRangeInfo = ProgressBarRangeInfo(fraction, 0f..1f, steps = 0)
                    setProgress { v ->
                        onSeek((v.coerceIn(0f, 1f) * dur).toULong())
                        true
                    }
                }
                .pointerInput(durationMs) {
                    detectTapGestures { o ->
                        haptics.tick()
                        onSeek(((o.x / size.width).coerceIn(0f, 1f) * dur).toULong())
                    }
                }
                .pointerInput(durationMs) {
                    detectDragGestures(
                        onDragStart = { o -> dragFraction = (o.x / size.width).coerceIn(0f, 1f); haptics.pickUp() },
                        onDragEnd = {
                            dragFraction?.let { onSeek((it * dur).toULong()) }
                            dragFraction = null
                        },
                        onDragCancel = { dragFraction = null },
                    ) { change, _ ->
                        dragFraction = (change.position.x / size.width).coerceIn(0f, 1f)
                    }
                },
        ) {
            val y = size.height / 2
            val stroke = 4.dp.toPx()
            val x = size.width * fraction
            val gap = 6.dp.toPx()
            // Unplayed track.
            if (buffering) {
                val dash = 6.dp.toPx()
                var sx = x + gap + (phase / (2 * PI.toFloat())) * dash * 2
                while (sx < size.width) {
                    drawLine(track, Offset(sx, y), Offset((sx + dash).coerceAtMost(size.width), y), stroke, StrokeCap.Round)
                    sx += dash * 2
                }
            } else if (x + gap < size.width) {
                drawLine(track, Offset(x + gap, y), Offset(size.width, y), stroke, StrokeCap.Round)
            }
            // Played groove.
            if (x > gap) {
                val wave = 3.dp.toPx() * amplitude
                val length = 28.dp.toPx()
                val path = Path()
                var px = 0f
                path.moveTo(0f, y)
                while (px < x - gap) {
                    px = (px + 2f).coerceAtMost(x - gap)
                    path.lineTo(px, y + wave * sin(px / length * 2f * PI.toFloat() - phase))
                }
                drawPath(path, active, style = Stroke(stroke, cap = StrokeCap.Round))
            }
            // Thumb: a short vertical bar.
            drawLine(active, Offset(x, y - 10.dp.toPx()), Offset(x, y + 10.dp.toPx()), 4.dp.toPx(), StrokeCap.Round)
        }
        Row(Modifier.fillMaxWidth()) {
            Text(fmtTime(shownMs), style = LocalExtraType.current.numeric, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.weight(1f))
            if (buffering) {
                Text("Buffering…", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                Spacer(Modifier.weight(1f))
            }
            Text(fmtTime(durationMs), style = LocalExtraType.current.numeric, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

// ---- Now Playing -----------------------------------------------------------

@Composable
fun NowPlayingScreen(
    p: PlayerUi,
    route: OutputRoute,
    sleep: SleepTimer.Mode,
    sleepMinutes: Long?,
    cb: PlayerCallbacks,
    modifier: Modifier = Modifier,
    coverModifier: Modifier = Modifier,
) {
    var queueOpen by remember { mutableStateOf(false) }
    var sleepOpen by remember { mutableStateOf(false) }
    val np = p.np
    val scope = rememberCoroutineScope()
    val haptics = rememberHaptics()
    // Drag the cover down to dismiss.
    val drag = remember { Animatable(0f) }
    val density = LocalDensity.current
    val dismissPx = with(density) { 160.dp.toPx() }

    Surface(modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
        // One art-coloured wash behind the cover; the art is the atmosphere.
        val wash = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.55f)
        val surface = MaterialTheme.colorScheme.surface
        BoxWithConstraints(
            Modifier
                .fillMaxSize()
                .background(androidx.compose.ui.graphics.Brush.verticalGradient(0f to wash, 0.65f to surface))
                .windowInsetsPadding(WindowInsets.safeDrawing),
        ) {
            val wide = maxWidth > maxHeight && maxWidth >= 600.dp
            val content: @Composable (Modifier) -> Unit = { m ->
                Column(m, horizontalAlignment = Alignment.CenterHorizontally) {
                    if (!wide) Spacer(Modifier.height(Space.sm))
                    TitleBlock(np.title, np.artist, np.album, p.controlling)
                    Spacer(Modifier.height(Space.lg))
                    GrooveSeekBar(np.positionMs, np.durationMs, np.playing, np.buffering, { cb.send(Command.Seek(it)) })
                    Spacer(Modifier.height(Space.md))
                    Transport(p, cb)
                    Spacer(Modifier.height(Space.lg))
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutputChip(route, p.controlling, cb)
                        Row {
                            IconButton(onClick = { sleepOpen = true }) {
                                Icon(
                                    TIcons.Timer,
                                    contentDescription = when (sleep) {
                                        SleepTimer.Mode.Off -> "Sleep timer"
                                        SleepTimer.Mode.EndOfTrack -> "Sleep timer: end of track"
                                        is SleepTimer.Mode.At -> "Sleep timer: $sleepMinutes minutes left"
                                    },
                                    tint = if (sleep != SleepTimer.Mode.Off) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            IconButton(onClick = { queueOpen = true }) { Icon(TIcons.Queue, contentDescription = "Queue") }
                        }
                    }
                }
            }
            val art: @Composable (Modifier) -> Unit = { m ->
                val playingScale by animateFloatAsState(if (np.playing) 1f else 0.92f, spatial(), label = "scale")
                val lobes by animateFloatAsState(if (np.playing) 1f else 0f, spatial(), label = "lobes")
                Box(
                    m
                        .graphicsLayer {
                            translationY = drag.value
                            val s = playingScale * (1f - (drag.value / dismissPx).coerceIn(0f, 1f) * 0.15f)
                            scaleX = s; scaleY = s
                        }
                        .pointerInput(Unit) {
                            detectVerticalDragGestures(
                                onDragEnd = {
                                    scope.launch {
                                        if (drag.value > dismissPx) {
                                            haptics.confirm(); cb.close()
                                        }
                                        drag.animateTo(0f)
                                    }
                                },
                            ) { _, dy -> scope.launch { drag.snapTo((drag.value + dy).coerceAtLeast(0f)) } }
                        },
                ) {
                    Box(coverModifier) {
                        Cover(
                            ArtRef.Current, key = np.title + np.album,
                            // Rounded square when paused, a 12-lobe scallop while playing.
                            shape = ScallopShape(12f, 0.022f * lobes, squareness = 1f - lobes),
                        )
                    }
                }
            }
            Column(Modifier.fillMaxSize().padding(horizontal = Space.xl)) {
                Row(Modifier.fillMaxWidth().padding(vertical = Space.xs), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = cb.close) { Icon(TIcons.ExpandDown, contentDescription = "Close player") }
                    Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                        Eyebrow(if (np.hasItem) "Playing from your queue" else "Nothing playing")
                    }
                    IconButton(onClick = cb.openSound) { Icon(TIcons.Tune, contentDescription = "Sound settings") }
                }
                if (!np.hasItem) {
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        MessageState(TIcons.Note, "Nothing is playing", "Pick an album or a track in your library to start.")
                    }
                } else if (wide) {
                    Row(Modifier.fillMaxSize(), verticalAlignment = Alignment.CenterVertically) {
                        art(Modifier.weight(1f).padding(Space.lg))
                        content(Modifier.weight(1f).padding(Space.lg))
                    }
                } else {
                    Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                        art(Modifier.widthIn(max = 420.dp).padding(vertical = Space.lg))
                    }
                    content(Modifier.fillMaxWidth().padding(bottom = Space.lg))
                }
            }
        }
    }
    if (queueOpen) QueueSheet(p.queue, cb, onDismiss = { queueOpen = false })
    if (sleepOpen) SleepSheet(sleep, sleepMinutes, cb.setSleep, onDismiss = { sleepOpen = false })
}

@Composable
private fun TitleBlock(title: String, artist: String, album: String, controlling: String?) {
    Column(Modifier.fillMaxWidth()) {
        Text(
            title, style = MaterialTheme.typography.headlineMedium, maxLines = 2, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.semantics { heading() },
        )
        Text(
            listOf(artist, album).filter { it.isNotEmpty() }.joinToString(" · "),
            style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (controlling != null) {
            Text(
                "Controlling $controlling", style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.primary,
            )
        }
    }
}

@Composable
private fun Transport(p: PlayerUi, cb: PlayerCallbacks) {
    val np = p.np
    val haptics = rememberHaptics()
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
        FilledTonalIconToggleButton(
            checked = np.shuffle, onCheckedChange = { cb.send(Command.SetShuffle(it)) },
            modifier = Modifier.size(48.dp).semantics { stateDescription = if (np.shuffle) "On" else "Off" },
        ) { Icon(TIcons.Shuffle, contentDescription = "Shuffle") }
        IconButton(onClick = { cb.send(Command.Previous) }, modifier = Modifier.size(64.dp)) {
            Icon(TIcons.Previous, contentDescription = "Previous track", modifier = Modifier.size(32.dp))
        }
        // The play button is the one big shape; it morphs from circle to rounded square.
        val radius by animateFloatAsState(if (np.playing) 28f else 48f, spatial(fast = true), label = "radius")
        FilledIconButton(
            onClick = { haptics.tick(); cb.send(Command.Toggle) },
            shape = RoundedCornerShape(radius.dp),
            colors = IconButtonDefaults.filledIconButtonColors(),
            modifier = Modifier.size(width = 96.dp, height = 80.dp),
        ) {
            Icon(if (np.playing) TIcons.Pause else TIcons.Play, contentDescription = if (np.playing) "Pause" else "Play", modifier = Modifier.size(36.dp))
        }
        IconButton(onClick = { cb.send(Command.Next) }, modifier = Modifier.size(64.dp)) {
            Icon(TIcons.Next, contentDescription = "Next track", modifier = Modifier.size(32.dp))
        }
        FilledTonalIconToggleButton(
            checked = np.repeat != RepeatMode.OFF,
            onCheckedChange = { cb.send(Command.SetRepeat(repeatNext(np.repeat))) },
            modifier = Modifier.size(48.dp).semantics {
                stateDescription = when (np.repeat) {
                    RepeatMode.OFF -> "Off"
                    RepeatMode.ALL -> "Repeat all"
                    RepeatMode.ONE -> "Repeat one"
                }
            },
        ) { Icon(if (np.repeat == RepeatMode.ONE) TIcons.RepeatOne else TIcons.Repeat, contentDescription = "Repeat") }
    }
}

@Composable
private fun OutputChip(route: OutputRoute, controlling: String?, cb: PlayerCallbacks) {
    val icon = when {
        controlling != null -> TIcons.Devices
        route.kind == OutputRoute.Kind.Bluetooth -> TIcons.Bluetooth
        route.kind == OutputRoute.Kind.Wired -> TIcons.Headphones
        route.kind == OutputRoute.Kind.Usb -> TIcons.Usb
        else -> TIcons.Speaker
    }
    AssistChip(
        onClick = if (controlling != null) cb.openDevices else cb.openSound,
        label = { Text(controlling ?: route.label, maxLines = 1, overflow = TextOverflow.Ellipsis) },
        leadingIcon = { Icon(icon, contentDescription = null, modifier = Modifier.size(AssistChipDefaults.IconSize)) },
        modifier = Modifier.heightIn(min = 48.dp).widthIn(max = 220.dp),
    )
}

// ---- queue sheet -----------------------------------------------------------

@Composable
fun QueueSheet(queue: List<QueueEntry>, cb: PlayerCallbacks, onDismiss: () -> Unit) {
    ModalBottomSheet(onDismissRequest = onDismiss) {
        QueueList(queue, cb, Modifier.fillMaxWidth().heightIn(max = 640.dp))
    }
}

/**
 * The queue: tap to jump; drag the handle to reorder; swipe to remove.
 * TalkBack gets "Move up", "Move down" and "Remove" actions instead.
 */
@Composable
fun QueueList(queue: List<QueueEntry>, cb: PlayerCallbacks, modifier: Modifier = Modifier) {
    val haptics = rememberHaptics()
    var saving by remember { mutableStateOf(false) }
    // Local order while dragging; reset whenever the core's queue changes.
    var order by remember(queue) { mutableStateOf(queue) }
    var dragging by remember { mutableStateOf<String?>(null) }
    var dragY by remember { mutableFloatStateOf(0f) }
    var rowPx by remember { mutableIntStateOf(1) }
    val latestQueue by rememberUpdatedState(queue)
    val list = rememberLazyListState(initialFirstVisibleItemIndex = queue.indexOfFirst { it.current }.coerceAtLeast(0))
    Column(modifier) {
        Row(Modifier.fillMaxWidth().padding(horizontal = Space.lg), verticalAlignment = Alignment.CenterVertically) {
            Text("Queue", style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f).semantics { heading() })
            Text(dev.tonearm.app.ui.components.count(queue.size, "track"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            TextButton(onClick = { saving = true }, enabled = queue.isNotEmpty()) { Text("Save as playlist") }
        }
        if (queue.isEmpty()) {
            MessageState(TIcons.Queue, "The queue is empty", "Play an album or add tracks with “Add to queue”.")
            return@Column
        }
        LazyColumn(state = list) {
            itemsIndexed(order, key = { _, e -> e.uid }) { i, e ->
                val isDragged = dragging == e.uid
                val swipe = rememberSwipeToDismissBoxState()
                SwipeToDismissBox(
                    swipe,
                    onDismiss = { v ->
                        if (v != SwipeToDismissBoxValue.Settled) {
                            haptics.confirm()
                            cb.send(Command.Remove(e.uid))
                        }
                    },
                    backgroundContent = {
                        Box(
                            Modifier.fillMaxSize().background(MaterialTheme.colorScheme.errorContainer).padding(horizontal = Space.xl),
                            contentAlignment = Alignment.CenterEnd,
                        ) { Icon(TIcons.Delete, contentDescription = null, tint = MaterialTheme.colorScheme.onErrorContainer) }
                    },
                    enableDismissFromStartToEnd = !e.current,
                    enableDismissFromEndToStart = !e.current,
                    modifier = Modifier
                        .zIndex(if (isDragged) 1f else 0f)
                        .graphicsLayer { if (isDragged) { translationY = dragY; shadowElevation = 8f } }
                        .animateItem(),
                ) {
                    QueueRow(
                        e, i, order.size,
                        onJump = { cb.send(Command.Jump(e.uid)) },
                        onMove = { to -> cb.send(Command.Move(e.uid, to.toUInt())) },
                        onRemove = { cb.send(Command.Remove(e.uid)) },
                        handleModifier = Modifier.pointerInput(e.uid) {
                            rowPx = size.height.coerceAtLeast(1)
                            // The handle is a dedicated target: it drags at once, no long press.
                            detectVerticalDragGestures(
                                onDragStart = { dragging = e.uid; dragY = 0f; haptics.pickUp() },
                                onDragEnd = {
                                    val from = latestQueue.indexOfFirst { it.uid == e.uid }
                                    val to = order.indexOfFirst { it.uid == e.uid }
                                    if (from >= 0 && to >= 0 && from != to) cb.send(Command.Move(e.uid, to.toUInt()))
                                    dragging = null; dragY = 0f
                                },
                                onDragCancel = { dragging = null; dragY = 0f; order = latestQueue },
                            ) { change, amount ->
                                change.consume()
                                dragY += amount
                                // Swap with a neighbour once dragged past half a row.
                                val idx = order.indexOfFirst { it.uid == e.uid }
                                val row = rowPx * 1.2f
                                if (dragY > row / 2 && idx < order.lastIndex) {
                                    order = order.toMutableList().also { it.add(idx + 1, it.removeAt(idx)) }
                                    dragY -= row; haptics.tick()
                                } else if (dragY < -row / 2 && idx > 0) {
                                    order = order.toMutableList().also { it.add(idx - 1, it.removeAt(idx)) }
                                    dragY += row; haptics.tick()
                                }
                            }
                        },
                    )
                }
            }
        }
    }
    if (saving) SavePlaylistDialog(onSave = { cb.saveQueue(it); saving = false }, onDismiss = { saving = false })
}

@Composable
private fun QueueRow(
    e: QueueEntry,
    index: Int,
    count: Int,
    onJump: () -> Unit,
    onMove: (Int) -> Unit,
    onRemove: () -> Unit,
    handleModifier: Modifier,
) {
    val bg = if (e.current) MaterialTheme.colorScheme.secondaryContainer else MaterialTheme.colorScheme.surfaceContainerLow
    Row(
        Modifier
            .fillMaxWidth()
            .background(bg)
            .clickable(onClick = onJump)
            .heightIn(min = 64.dp)
            .padding(start = Space.lg)
            .semantics(mergeDescendants = true) {
                stateDescription = if (e.current) "Playing now" else ""
                customActions = buildList {
                    if (index > 0) add(CustomAccessibilityAction("Move up") { onMove(index - 1); true })
                    if (index < count - 1) add(CustomAccessibilityAction("Move down") { onMove(index + 1); true })
                    if (!e.current) add(CustomAccessibilityAction("Remove from queue") { onRemove(); true })
                }
            },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                e.title, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
                color = if (e.current) MaterialTheme.colorScheme.onSecondaryContainer else MaterialTheme.colorScheme.onSurface,
            )
            Text(
                "${e.artist} · ${fmtTime(e.durationMs)}", style = MaterialTheme.typography.bodySmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis, color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Box(handleModifier.size(56.dp), contentAlignment = Alignment.Center) {
            Icon(TIcons.Drag, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun SavePlaylistDialog(onSave: (String) -> Unit, onDismiss: () -> Unit) {
    var name by remember { mutableStateOf("") }
    androidx.compose.material3.AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Save queue as playlist") },
        text = { OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true) },
        confirmButton = { TextButton(onClick = { onSave(name.trim()) }, enabled = name.isNotBlank()) { Text("Save") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

// ---- sleep timer -----------------------------------------------------------

@Composable
fun SleepSheet(mode: SleepTimer.Mode, minutesLeft: Long?, onSet: (SleepTimer.Mode) -> Unit, onDismiss: () -> Unit) {
    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(Modifier.fillMaxWidth().padding(bottom = Space.xl)) {
            Text(
                "Sleep timer", style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.padding(horizontal = Space.lg).semantics { heading() },
            )
            Text(
                when (mode) {
                    SleepTimer.Mode.Off -> "Playback fades out and pauses."
                    SleepTimer.Mode.EndOfTrack -> "Pausing at the end of this track."
                    is SleepTimer.Mode.At -> "Pausing in $minutesLeft min."
                },
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = Space.lg, vertical = Space.xs),
            )
            val haptics = rememberHaptics()
            fun pick(m: SleepTimer.Mode) { haptics.confirm(); onSet(m); onDismiss() }
            for (min in listOf(15, 30, 45, 60)) {
                SheetChoice("$min minutes", false) {
                    pick(SleepTimer.Mode.At(android.os.SystemClock.elapsedRealtime() + min * 60_000L))
                }
            }
            SheetChoice("End of track", mode == SleepTimer.Mode.EndOfTrack) { pick(SleepTimer.Mode.EndOfTrack) }
            if (mode != SleepTimer.Mode.Off) SheetChoice("Turn off", false) { pick(SleepTimer.Mode.Off) }
        }
    }
}

@Composable
private fun SheetChoice(label: String, selected: Boolean, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).heightIn(min = 56.dp).padding(horizontal = Space.lg),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
        if (selected) Icon(TIcons.Check, contentDescription = "Selected", tint = MaterialTheme.colorScheme.primary)
    }
}
