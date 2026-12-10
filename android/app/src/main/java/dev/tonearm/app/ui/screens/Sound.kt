package dev.tonearm.app.ui.screens

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import dev.tonearm.app.data.Actions
import dev.tonearm.app.data.Load
import dev.tonearm.app.ui.SoundPage
import dev.tonearm.app.ui.components.ErrorState
import dev.tonearm.app.ui.components.LocalCore
import dev.tonearm.app.ui.components.ListRow
import dev.tonearm.app.ui.components.SectionHeader
import dev.tonearm.app.ui.components.SkeletonList
import dev.tonearm.app.ui.theme.LocalExtraType
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TIcons
import dev.tonearm.app.ui.theme.rememberHaptics
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.BandLayout
import uniffi.tonearm_ffi.CrossfeedPreset
import uniffi.tonearm_ffi.CurvePoint
import uniffi.tonearm_ffi.DspConfig
import uniffi.tonearm_ffi.DspProfileItem
import uniffi.tonearm_ffi.DspRanges
import uniffi.tonearm_ffi.DspState
import uniffi.tonearm_ffi.FilterKind
import uniffi.tonearm_ffi.GraphicPreset
import uniffi.tonearm_ffi.ImportReport
import uniffi.tonearm_ffi.Normalisation
import uniffi.tonearm_ffi.PeqFilter
import uniffi.tonearm_ffi.ProfileStatus
import uniffi.tonearm_ffi.Range
import uniffi.tonearm_ffi.ReplayGainMode
import uniffi.tonearm_ffi.SkipSilence
import uniffi.tonearm_ffi.VirtualizerMode
import uniffi.tonearm_ffi.dspApplyGraphicPreset
import uniffi.tonearm_ffi.dspEqCurve
import uniffi.tonearm_ffi.dspGraphicBands
import uniffi.tonearm_ffi.dspGraphicPresetName
import uniffi.tonearm_ffi.dspRanges
import uniffi.tonearm_ffi.dspSetGraphicLayout
import kotlin.math.abs
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.roundToInt

// ---- formatting ------------------------------------------------------------

fun fmtDb(v: Float): String = when {
    abs(v) < 0.05f -> "0 dB"
    v > 0 -> "+%.1f dB".format(v)
    else -> "−%.1f dB".format(-v)
}

fun spokenDb(v: Float): String = when {
    abs(v) < 0.05f -> "0 decibels"
    v > 0 -> "plus %.1f decibels".format(v)
    else -> "minus %.1f decibels".format(-v)
}

fun fmtHz(v: Float): String = if (v >= 1000f) {
    val k = v / 1000f
    if (k >= 10f || abs(k - k.roundToInt()) < 0.05f) "${k.roundToInt()} kHz" else "%.1f kHz".format(k)
} else {
    "${v.roundToInt()} Hz"
}

fun spokenHz(v: Float): String = if (v >= 1000f) "%.1f kilohertz".format(v / 1000f) else "${v.roundToInt()} hertz"

// ---- state holder ----------------------------------------------------------

/**
 * Sound settings for the active output. Edits apply at once on screen and
 * reach the engine through a conflated channel: during a drag only the
 * latest config is sent, and the engine glides to it (A16, 20 ms).
 */
class SoundModel(private val core: uniffi.tonearm_ffi.Core, private val actions: Actions) {
    var state by mutableStateOf<Load<DspState>>(Load.Loading)
        private set
    var profiles by mutableStateOf<List<DspProfileItem>>(emptyList())
        private set
    val ranges: DspRanges = dspRanges()
    private val pending = Channel<DspConfig>(Channel.CONFLATED)

    suspend fun load() {
        state = withContext(Dispatchers.IO) {
            runCatching { core.dspState() }.fold({ Load.Ready(it) }, { Load.Failed(it.message ?: "$it") })
        }
        profiles = withContext(Dispatchers.IO) { runCatching { core.dspProfiles() }.getOrDefault(emptyList()) }
    }

    /** Runs forever: sends the latest edit to the engine. */
    suspend fun pump() {
        for (cfg in pending) {
            val r = withContext(Dispatchers.IO) { runCatching { core.setDspConfig(cfg) } }
            r.onSuccess { s ->
                val local = (state as? Load.Ready)?.value
                // Keep the local config if the user moved on meanwhile.
                state = Load.Ready(if (local != null && local.config != cfg) s.copy(config = local.config) else s)
            }.onFailure { actions.say("Couldn't apply: ${it.message}") }
        }
    }

    val current: DspState? get() = (state as? Load.Ready)?.value

    fun edit(f: (DspConfig) -> DspConfig) {
        val s = current ?: return
        val cfg = f(s.config)
        state = Load.Ready(s.copy(config = cfg, status = if (s.profileId != null) ProfileStatus.MODIFIED else s.status))
        pending.trySend(cfg)
    }

    /** Calls that return a new state (bypass, profiles, speed …). */
    fun call(failure: String, block: uniffi.tonearm_ffi.Core.() -> DspState) {
        actions.fetch(failure, { core.block() }) { state = Load.Ready(it) }
    }

    fun refreshProfiles() {
        actions.fetch("Couldn't list profiles", { dspProfiles() }) { profiles = it }
    }

    fun import(text: String, done: (ImportReport) -> Unit) {
        actions.fetch("Couldn't import the AutoEQ file", { importAutoeq(text) }) {
            state = Load.Ready(it.state)
            done(it.report)
        }
    }
}

@Composable
fun SoundRoute(page: SoundPage?, actions: Actions, onBack: (() -> Unit)?, onOpen: (SoundPage) -> Unit) {
    val core = LocalCore.current ?: return
    val model = remember { SoundModel(core, actions) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(model) { model.load() }
    LaunchedEffect(model) { model.pump() }
    when (val s = model.state) {
        Load.Loading -> SkeletonList(rows = 6, cover = false)
        is Load.Failed -> ErrorState(s.message, { scope.launch { model.load() } }, what = "sound settings")
        is Load.Ready -> when (page) {
            null -> SoundHub(s.value, model, onBack, onOpen)
            SoundPage.Graphic -> GraphicEqPage(s.value, model, onBack)
            SoundPage.Parametric -> ParametricPage(s.value, model, onBack)
            SoundPage.Dynamics -> DynamicsPage(s.value, model, onBack)
            SoundPage.Spatial -> SpatialPage(s.value, model, onBack)
            SoundPage.ReplayGain -> ReplayGainPage(s.value, model, onBack)
            SoundPage.Speed -> SpeedPage(s.value, model, onBack)
        }
    }
}

// ---- shared controls -------------------------------------------------------

/**
 * A labelled slider with its value in tabular figures. Snaps to the range's
 * step, clicks a detent (haptic) at the default value, and reads as
 * "label, value" to TalkBack.
 */
@Composable
fun ValueSlider(
    label: String,
    value: Float,
    range: Range,
    format: (Float) -> String,
    onChange: (Float) -> Unit,
    modifier: Modifier = Modifier,
    spoken: (Float) -> String = format,
    enabled: Boolean = true,
    log: Boolean = false,
) {
    val haptics = rememberHaptics()
    // Log sliders (frequencies) move in octaves.
    fun toPos(v: Float) = if (log) ((ln(v / range.min) / ln(range.max / range.min))).coerceIn(0f, 1f) else v
    fun fromPos(p: Float) = if (log) range.min * (range.max / range.min).pow(p) else p
    Column(modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.xs)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(label, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
            Text(format(value), style = LocalExtraType.current.numeric, color = MaterialTheme.colorScheme.primary)
        }
        Slider(
            value = toPos(value),
            onValueChange = { p ->
                var v = fromPos(p)
                if (range.step > 0f && !log) v = (Math.round(v / range.step) * range.step)
                v = v.coerceIn(range.min, range.max)
                val span = range.max - range.min
                // Detent at the default: snap within 1.5 % of the span.
                if (abs(v - range.default) < span * 0.015f) v = range.default
                if (v == range.default && value != range.default) haptics.tick()
                if (v != value) onChange(v)
            },
            valueRange = if (log) 0f..1f else range.min..range.max,
            enabled = enabled,
            modifier = Modifier.heightIn(min = 48.dp).semantics {
                contentDescription = label
                stateDescription = spoken(value)
            },
        )
    }
}

@Composable
fun <T> ChoiceRow(label: String, options: List<Pair<T, String>>, selected: T, onSelect: (T) -> Unit) {
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.sm)) {
        Text(label, style = MaterialTheme.typography.bodyLarge)
        Spacer(Modifier.height(Space.sm))
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
            options.forEachIndexed { i, (v, text) ->
                SegmentedButton(
                    selected = v == selected, onClick = { onSelect(v) },
                    shape = SegmentedButtonDefaults.itemShape(i, options.size),
                ) { Text(text, maxLines = 1) }
            }
        }
    }
}

/** Frequency response, log x (20 Hz–20 kHz), ±`span` dB, with 0 dB and octave grid. */
@Composable
fun CurveView(
    points: List<CurvePoint>,
    modifier: Modifier = Modifier,
    span: Float = 15f,
    handles: List<Pair<Float, Float>> = emptyList(),
    active: Int? = null,
    onDrag: ((Int, Float) -> Unit)? = null,
    onRelease: (() -> Unit)? = null,
    description: String,
) {
    // The Sound screens' one accent is tertiary (docs/android-ui.md §2).
    val line = MaterialTheme.colorScheme.tertiary
    val fill = MaterialTheme.colorScheme.tertiary.copy(alpha = 0.12f)
    val grid = MaterialTheme.colorScheme.outlineVariant
    val handleColor = MaterialTheme.colorScheme.tertiary
    val handleRing = MaterialTheme.colorScheme.surface
    var dragging by remember { mutableStateOf<Int?>(null) }
    // Gesture handlers outlive recompositions: always call the latest callbacks.
    val drag by rememberUpdatedState(onDrag)
    val release by rememberUpdatedState(onRelease)
    fun xOf(hz: Float, w: Float) = (ln(hz / 20f) / ln(1000f)) * w
    fun yOf(db: Float, h: Float) = h / 2 - (db / span) * (h / 2)
    Canvas(
        modifier
            .fillMaxWidth()
            .height(200.dp)
            .semantics { contentDescription = description }
            .then(
                if (onDrag != null && handles.isNotEmpty()) {
                    Modifier.pointerInput(handles.size) {
                        fun nearest(x: Float): Int = handles.indices.minBy { abs(xOf(handles[it].first, size.width.toFloat()) - x) }
                        fun db(y: Float) = ((size.height / 2f - y) / (size.height / 2f) * span).coerceIn(-span, span)
                        detectDragGestures(
                            onDragStart = { o -> dragging = nearest(o.x); drag?.invoke(dragging!!, db(o.y)) },
                            onDragEnd = { dragging = null; release?.invoke() },
                            onDragCancel = { dragging = null },
                        ) { change, _ -> dragging?.let { drag?.invoke(it, db(change.position.y)) } }
                    }.pointerInput(handles.size) {
                        detectTapGestures { o ->
                            val i = handles.indices.minBy { abs(xOf(handles[it].first, size.width.toFloat()) - o.x) }
                            drag?.invoke(i, ((size.height / 2f - o.y) / (size.height / 2f) * span).coerceIn(-span, span))
                            release?.invoke()
                        }
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        val w = size.width
        val h = size.height
        // Grid: 0 dB, ±span/2, and decades.
        drawLine(grid, Offset(0f, h / 2), Offset(w, h / 2), 1.dp.toPx())
        for (db in listOf(-span / 2, span / 2)) {
            drawLine(grid, Offset(0f, yOf(db, h)), Offset(w, yOf(db, h)), 1.dp.toPx(), pathEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f)))
        }
        for (hz in listOf(100f, 1000f, 10000f)) {
            drawLine(grid, Offset(xOf(hz, w), 0f), Offset(xOf(hz, w), h), 1.dp.toPx(), pathEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f)))
        }
        if (points.isNotEmpty()) {
            val path = Path()
            points.forEachIndexed { i, p ->
                val x = xOf(p.hz, w)
                val y = yOf(p.db.coerceIn(-span, span), h)
                if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            val area = Path().apply {
                addPath(path)
                lineTo(xOf(points.last().hz, w), h / 2)
                lineTo(xOf(points.first().hz, w), h / 2)
                close()
            }
            drawPath(area, fill, style = Fill)
            drawPath(path, line, style = Stroke(3.dp.toPx(), cap = StrokeCap.Round))
        }
        handles.forEachIndexed { i, (hz, db) ->
            val c = Offset(xOf(hz, w), yOf(db.coerceIn(-span, span), h))
            val r = if (i == (dragging ?: active)) 11.dp.toPx() else 7.dp.toPx()
            drawCircle(handleRing, r + 2.dp.toPx(), c)
            drawCircle(handleColor, r, c)
        }
    }
}

@Composable
private fun rememberCurve(config: DspConfig): List<CurvePoint> {
    val pts by produceState(emptyList<CurvePoint>(), config) {
        value = withContext(Dispatchers.Default) { runCatching { dspEqCurve(config, 160u) }.getOrDefault(emptyList()) }
    }
    return pts
}

// ---- hub -------------------------------------------------------------------

@Composable
private fun SoundHub(s: DspState, model: SoundModel, onBack: (() -> Unit)?, onOpen: (SoundPage) -> Unit) {
    val c = s.config
    val curve = rememberCurve(c)
    var importReport by remember { mutableStateOf<ImportReport?>(null) }
    val importer = rememberAutoEqImporter(model) { importReport = it }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Sound", onBack) }
        item {
            Text(
                "Settings for ${s.outputLabel}. Each output keeps its own.",
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = Space.lg),
            )
        }
        item { ProfileBar(s, model) }
        item {
            Box(Modifier.padding(horizontal = Space.lg, vertical = Space.sm).clickable { onOpen(SoundPage.Graphic) }) {
                CurveView(
                    if (s.globalBypass || s.outputBypass) emptyList() else curve,
                    description = "Frequency response of the current settings. Opens the graphic equaliser.",
                )
            }
        }
        item {
            SettingsGroup {
                SwitchRow(
                    "Sound processing", if (s.globalBypass) "Off everywhere: bit-perfect playback" else "On",
                    !s.globalBypass, { on -> model.call("Couldn't change processing") { setGlobalBypass(!on) } },
                )
                SwitchRow(
                    "Bypass on ${s.outputLabel}", "Plays untouched on this output only",
                    s.outputBypass, { b -> model.call("Couldn't change bypass") { setOutputBypass(b) } },
                    enabled = !s.globalBypass,
                )
            }
        }
        item { SectionHeader("Adjust") }
        item {
            SettingsGroup {
                HubRow("Graphic EQ", if (c.graphic.enabled) "${c.graphic.gainsDb.size} bands" else "Off", TIcons.Tune) { onOpen(SoundPage.Graphic) }
                HubRow(
                    "Parametric EQ",
                    if (c.parametric.enabled && c.parametric.filters.isNotEmpty()) "${c.parametric.filters.size} filters" else "Off",
                    TIcons.Tune,
                ) { onOpen(SoundPage.Parametric) }
                HubRow(
                    "Dynamics",
                    listOfNotNull(
                        "Compressor".takeIf { c.dynamics.compressor.enabled },
                        "Limiter".takeIf { c.limiter.enabled },
                    ).joinToString(", ").ifEmpty { "Off" },
                    TIcons.Speaker,
                ) { onOpen(SoundPage.Dynamics) }
                HubRow(
                    "Spatial",
                    listOfNotNull(
                        "Crossfeed".takeIf { c.spatial.crossfeed.enabled },
                        "Mono".takeIf { c.spatial.mono },
                        "Virtualizer".takeIf { c.spatial.virtualizer != VirtualizerMode.OFF },
                    ).joinToString(", ").ifEmpty { "Off" },
                    TIcons.Headphones,
                ) { onOpen(SoundPage.Spatial) }
                HubRow("ReplayGain", rgLabel(c.replaygain.mode), TIcons.Album) { onOpen(SoundPage.ReplayGain) }
                HubRow(
                    "Speed & pitch", "%.2f× · %s".format(s.speed, if (s.pitch == 0f) "pitch unchanged" else "%+.1f st".format(s.pitch)),
                    TIcons.Speed,
                ) { onOpen(SoundPage.Speed) }
            }
        }
        item {
            Row(Modifier.padding(Space.lg), horizontalArrangement = Arrangement.spacedBy(Space.sm)) {
                FilledTonalButton(onClick = importer, modifier = Modifier.heightIn(min = 48.dp)) {
                    Icon(TIcons.Import, null); Spacer(Modifier.width(Space.sm)); Text("Import AutoEQ")
                }
                OutlinedButton(onClick = { model.call("Couldn't reset") { resetDsp() } }, modifier = Modifier.heightIn(min = 48.dp)) {
                    Text("Reset all")
                }
            }
        }
    }
    importReport?.let { r -> ImportReportDialog(r) { importReport = null } }
}

@Composable
private fun HubRow(title: String, summary: String, icon: androidx.compose.ui.graphics.vector.ImageVector, onClick: () -> Unit) {
    ListRow(title, summary, onClick = onClick, leading = { Icon(icon, null) }, trailing = { Icon(TIcons.ChevronRight, null) })
}

private fun rgLabel(m: ReplayGainMode) = when (m) {
    ReplayGainMode.OFF -> "Off"
    ReplayGainMode.TRACK -> "Track"
    ReplayGainMode.ALBUM -> "Album"
    ReplayGainMode.AUTO -> "Auto"
    ReplayGainMode.PREFER_ALBUM -> "Prefer album"
    ReplayGainMode.PREFER_TRACK -> "Prefer track"
}

/** Profile picker: load, save, save as, rename, delete. */
@Composable
private fun ProfileBar(s: DspState, model: SoundModel) {
    var menu by remember { mutableStateOf(false) }
    var naming by remember { mutableStateOf<String?>(null) } // "new" or "rename"
    LaunchedEffect(Unit) { model.refreshProfiles() }
    Row(Modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.sm), verticalAlignment = Alignment.CenterVertically) {
        Box {
            AssistChip(
                onClick = { menu = true },
                label = {
                    Text(
                        (s.profileName ?: "No profile") + when (s.status) {
                            ProfileStatus.MODIFIED -> " · modified"
                            else -> ""
                        },
                    )
                },
                trailingIcon = { Icon(TIcons.ExpandDown, null) },
                modifier = Modifier.heightIn(min = 48.dp).semantics { contentDescription = "Profile: ${s.profileName ?: "none"}. Choose a profile." },
            )
            DropdownMenu(menu, onDismissRequest = { menu = false }) {
                model.profiles.forEach { p ->
                    DropdownMenuItem(
                        text = { Text(p.name) },
                        onClick = { menu = false; model.call("Couldn't load ${p.name}") { loadDspProfile(p.id) } },
                        trailingIcon = if (p.id == s.profileId) ({ Icon(TIcons.Check, "Selected") }) else null,
                    )
                }
                if (model.profiles.isNotEmpty()) HorizontalDivider()
                DropdownMenuItem({ Text("Save as new profile…") }, onClick = { menu = false; naming = "new" })
                if (s.profileId != null) {
                    DropdownMenuItem({ Text("Rename…") }, onClick = { menu = false; naming = "rename" })
                    DropdownMenuItem({ Text("Delete profile") }, onClick = {
                        menu = false
                        val id = s.profileId!!
                        model.call("Couldn't delete the profile") { deleteDspProfile(id) }
                        model.refreshProfiles()
                    })
                }
            }
        }
        Spacer(Modifier.weight(1f))
        if (s.status == ProfileStatus.MODIFIED && s.profileId != null) {
            TextButton(onClick = { model.call("Couldn't save") { saveDspProfile() } }) { Text("Save") }
        }
    }
    naming?.let { mode ->
        var name by remember(mode) { mutableStateOf(if (mode == "rename") s.profileName.orEmpty() else "") }
        AlertDialog(
            onDismissRequest = { naming = null },
            title = { Text(if (mode == "rename") "Rename profile" else "Save as new profile") },
            text = { OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true) },
            confirmButton = {
                TextButton(enabled = name.isNotBlank(), onClick = {
                    naming = null
                    val n = name.trim()
                    if (mode == "rename") {
                        val id = s.profileId ?: return@TextButton
                        model.call("Couldn't rename") { renameDspProfile(id, n); dspState() }
                    } else {
                        model.call("Couldn't save the profile") { saveDspProfileAs(n) }
                    }
                    model.refreshProfiles()
                }) { Text("Save") }
            },
            dismissButton = { TextButton(onClick = { naming = null }) { Text("Cancel") } },
        )
    }
}

/** Opens a text file with the system picker and imports it as AutoEQ. */
@Composable
private fun rememberAutoEqImporter(model: SoundModel, onReport: (ImportReport) -> Unit): () -> Unit {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val text = withContext(Dispatchers.IO) {
                runCatching { context.contentResolver.openInputStream(uri)?.use { it.readBytes().take(256 * 1024).toByteArray().decodeToString() } }.getOrNull()
            }
            if (text == null) model.import("", onReport) else model.import(text, onReport)
        }
    }
    return { pick.launch(arrayOf("text/plain", "text/*", "application/octet-stream")) }
}

@Composable
private fun ImportReportDialog(r: ImportReport, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("AutoEQ imported") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(Space.xs)) {
                Text(
                    listOfNotNull(
                        "${r.filters} filters".takeIf { r.filters > 0u },
                        "${r.graphicPoints} graphic points".takeIf { r.graphicPoints > 0u },
                        "preamp ${fmtDb(r.preampDb)}",
                    ).joinToString(" · "),
                )
                r.issues.forEach { Text("• $it", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
        },
        confirmButton = { TextButton(onClick = onDismiss) { Text("Done") } },
    )
}

// ---- graphic EQ ------------------------------------------------------------

@Composable
private fun GraphicEqPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val g = s.config.graphic
    // `freqs` holds only custom layouts; the core knows the standard ones.
    val bands = remember(g.layout, g.freqs) { runCatching { dspGraphicBands(g) }.getOrDefault(emptyList()) }
    val curve = rememberCurve(s.config)
    val haptics = rememberHaptics()
    val r = model.ranges
    var presetMenu by remember { mutableStateOf(false) }
    var focusBand by remember { mutableIntStateOf(-1) }
    fun setBand(i: Int, raw: Float) {
        var v = (Math.round(raw / r.bandGainDb.step.coerceAtLeast(0.1f)) * r.bandGainDb.step.coerceAtLeast(0.1f)).coerceIn(r.bandGainDb.min, r.bandGainDb.max)
        if (abs(v) < 0.4f) v = 0f
        val old = model.current?.config?.graphic?.gainsDb?.getOrNull(i) ?: return
        if (v == old) return
        if (v == 0f || v == r.bandGainDb.min || v == r.bandGainDb.max) haptics.tick()
        focusBand = i
        model.edit { c -> c.copy(graphic = c.graphic.copy(enabled = true, gainsDb = c.graphic.gainsDb.toMutableList().also { it[i] = v })) }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item {
            PageTitle("Graphic EQ", onBack) {
                Box {
                    TextButton(onClick = { presetMenu = true }) { Text("Presets") }
                    DropdownMenu(presetMenu, onDismissRequest = { presetMenu = false }) {
                        GraphicPreset.entries.forEach { p ->
                            DropdownMenuItem({ Text(dspGraphicPresetName(p)) }, onClick = {
                                presetMenu = false
                                model.edit { c -> c.copy(graphic = dspApplyGraphicPreset(c.graphic, p).copy(enabled = true)) }
                            })
                        }
                    }
                }
            }
        }
        item {
            SettingsGroup {
                SwitchRow("Graphic EQ", null, g.enabled, { on -> model.edit { c -> c.copy(graphic = c.graphic.copy(enabled = on)) } })
            }
        }
        item {
            Box(Modifier.padding(horizontal = Space.lg, vertical = Space.sm)) {
                CurveView(
                    curve,
                    span = r.bandGainDb.max,
                    handles = bands.zip(g.gainsDb),
                    active = focusBand.takeIf { it >= 0 },
                    onDrag = ::setBand,
                    description = "Equaliser curve. Drag a handle up or down, or use the band sliders below.",
                )
            }
        }
        item {
            ChoiceRow(
                "Bands",
                listOf(BandLayout.FIVE to "5", BandLayout.TEN to "10", BandLayout.FIFTEEN to "15", BandLayout.THIRTY_ONE to "31"),
                g.layout,
            ) { l -> model.edit { c -> c.copy(graphic = dspSetGraphicLayout(c.graphic, l, emptyList())) } }
        }
        item {
            Row(Modifier.padding(horizontal = Space.lg), verticalAlignment = Alignment.CenterVertically) {
                Text("Changing bands resets the gains.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                TextButton(onClick = { model.edit { c -> c.copy(graphic = c.graphic.copy(gainsDb = c.graphic.gainsDb.map { 0f })) } }) { Text("Flatten") }
            }
        }
        item { SectionHeader("Band gains") }
        itemsIndexed(bands, key = { i, f -> "$i-$f" }) { i, f ->
            ValueSlider(
                fmtHz(f), g.gainsDb.getOrElse(i) { 0f }, r.bandGainDb, ::fmtDb, { setBand(i, it) },
                spoken = ::spokenDb,
                modifier = Modifier.semantics { contentDescription = spokenHz(f) },
            )
        }
        item { SectionHeader("Tone and preamp") }
        item {
            val t = s.config.tone
            ValueSlider("Bass", t.bassDb, r.toneDb, ::fmtDb, { v -> model.edit { c -> c.copy(tone = c.tone.copy(bassDb = v)) } }, spoken = ::spokenDb)
            ValueSlider("Treble", t.trebleDb, r.toneDb, ::fmtDb, { v -> model.edit { c -> c.copy(tone = c.tone.copy(trebleDb = v)) } }, spoken = ::spokenDb)
            ValueSlider("Bass boost", t.bassBoost, r.bassBoost, { "%.0f %%".format(it * 100 / r.bassBoost.max.coerceAtLeast(1f)) }, { v -> model.edit { c -> c.copy(tone = c.tone.copy(bassBoost = v)) } })
            val p = s.config.preamp
            SwitchRow("Automatic preamp", "Lowers the level so boosts don't clip", p.auto, { on -> model.edit { c -> c.copy(preamp = c.preamp.copy(auto = on)) } })
            ValueSlider("Preamp", p.gainDb, r.preampDb, ::fmtDb, { v -> model.edit { c -> c.copy(preamp = c.preamp.copy(gainDb = v)) } }, spoken = ::spokenDb, enabled = !p.auto)
        }
    }
}

// ---- parametric EQ ---------------------------------------------------------

private val filterKinds = listOf(
    FilterKind.PEAKING to "Peak", FilterKind.LOW_SHELF to "Low shelf", FilterKind.HIGH_SHELF to "High shelf",
    FilterKind.LOW_PASS to "Low-pass", FilterKind.HIGH_PASS to "High-pass", FilterKind.BAND_PASS to "Band-pass",
    FilterKind.NOTCH to "Notch", FilterKind.ALL_PASS to "All-pass",
)

private fun hasGain(k: FilterKind) = k == FilterKind.PEAKING || k == FilterKind.LOW_SHELF || k == FilterKind.HIGH_SHELF

@Composable
private fun ParametricPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val p = s.config.parametric
    val r = model.ranges
    val curve = rememberCurve(s.config)
    var report by remember { mutableStateOf<ImportReport?>(null) }
    val importer = rememberAutoEqImporter(model) { report = it }
    fun setFilter(i: Int, f: (PeqFilter) -> PeqFilter) =
        model.edit { c -> c.copy(parametric = c.parametric.copy(enabled = true, filters = c.parametric.filters.toMutableList().also { it[i] = f(it[i]) })) }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Parametric EQ", onBack) { TextButton(onClick = importer) { Text("Import AutoEQ") } } }
        item { SettingsGroup { SwitchRow("Parametric EQ", null, p.enabled, { on -> model.edit { c -> c.copy(parametric = c.parametric.copy(enabled = on)) } }) } }
        item {
            Box(Modifier.padding(horizontal = Space.lg, vertical = Space.sm)) {
                CurveView(
                    curve, handles = p.filters.filter { it.enabled }.map { it.freqHz to (if (hasGain(it.kind)) it.gainDb else 0f) },
                    description = "Equaliser curve with ${p.filters.size} filters.",
                )
            }
        }
        if (p.filters.isEmpty()) {
            item {
                Text(
                    "No filters. Add one, or import a headphone correction from AutoEQ.",
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(Space.lg),
                )
            }
        }
        itemsIndexed(p.filters, key = { i, _ -> i }) { i, f ->
            SettingsGroup {
                Row(Modifier.padding(start = Space.lg, end = Space.xs), verticalAlignment = Alignment.CenterVertically) {
                    Text("Filter ${i + 1}", style = MaterialTheme.typography.titleSmall, modifier = Modifier.weight(1f).semantics { heading() })
                    var kindMenu by remember { mutableStateOf(false) }
                    Box {
                        TextButton(onClick = { kindMenu = true }) { Text(filterKinds.first { it.first == f.kind }.second) }
                        DropdownMenu(kindMenu, onDismissRequest = { kindMenu = false }) {
                            filterKinds.forEach { (k, label) ->
                                DropdownMenuItem({ Text(label) }, onClick = { kindMenu = false; setFilter(i) { it.copy(kind = k) } })
                            }
                        }
                    }
                    androidx.compose.material3.Switch(f.enabled, { on -> setFilter(i) { it.copy(enabled = on) } }, modifier = Modifier.semantics { contentDescription = "Filter ${i + 1} on" })
                    IconButton(onClick = {
                        model.edit { c -> c.copy(parametric = c.parametric.copy(filters = c.parametric.filters.toMutableList().also { it.removeAt(i) })) }
                    }) { Icon(TIcons.Delete, contentDescription = "Remove filter ${i + 1}") }
                }
                ValueSlider("Frequency", f.freqHz, r.peqFreqHz, ::fmtHz, { v -> setFilter(i) { it.copy(freqHz = v) } }, spoken = ::spokenHz, log = true)
                if (hasGain(f.kind)) {
                    ValueSlider("Gain", f.gainDb, r.peqGainDb, ::fmtDb, { v -> setFilter(i) { it.copy(gainDb = v) } }, spoken = ::spokenDb)
                }
                ValueSlider("Q", f.q, r.peqQ, { "%.2f".format(it) }, { v -> setFilter(i) { it.copy(q = v) } })
            }
        }
        item {
            Box(Modifier.padding(Space.lg)) {
                FilledTonalButton(
                    enabled = p.filters.size < r.maxPeqFilters.toInt(),
                    onClick = {
                        model.edit { c ->
                            c.copy(parametric = c.parametric.copy(enabled = true, filters = c.parametric.filters + PeqFilter(true, FilterKind.PEAKING, 1000f, 0f, 1f, null)))
                        }
                    },
                    modifier = Modifier.heightIn(min = 48.dp),
                ) { Icon(TIcons.Add, null); Spacer(Modifier.width(Space.sm)); Text("Add filter") }
            }
        }
    }
    report?.let { ImportReportDialog(it) { report = null } }
}

// ---- dynamics --------------------------------------------------------------

@Composable
private fun DynamicsPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val d = s.config.dynamics
    val l = s.config.limiter
    val r = model.ranges
    val ms: (Float) -> String = { "${it.roundToInt()} ms" }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Dynamics", onBack) }
        item { SectionHeader("Compressor") }
        item {
            SettingsGroup {
                val cp = d.compressor
                fun e(f: (uniffi.tonearm_ffi.CompressorConfig) -> uniffi.tonearm_ffi.CompressorConfig) =
                    model.edit { c -> c.copy(dynamics = c.dynamics.copy(compressor = f(c.dynamics.compressor))) }
                SwitchRow("Compressor", "Evens out loud and quiet passages", cp.enabled, { on -> e { it.copy(enabled = on) } })
                if (cp.enabled) {
                    ValueSlider("Threshold", cp.thresholdDb, r.compThresholdDb, ::fmtDb, { v -> e { it.copy(thresholdDb = v) } }, spoken = ::spokenDb)
                    ValueSlider("Ratio", cp.ratio, r.compRatio, { "%.1f:1".format(it) }, { v -> e { it.copy(ratio = v) } })
                    ValueSlider("Knee", cp.kneeDb, r.kneeDb, ::fmtDb, { v -> e { it.copy(kneeDb = v) } })
                    ValueSlider("Attack", cp.attackMs, r.attackMs, ms, { v -> e { it.copy(attackMs = v) } })
                    ValueSlider("Release", cp.releaseMs, r.releaseMs, ms, { v -> e { it.copy(releaseMs = v) } })
                    ValueSlider("Make-up gain", cp.postGainDb, r.gainDb, ::fmtDb, { v -> e { it.copy(postGainDb = v) } }, spoken = ::spokenDb)
                }
            }
        }
        item { SectionHeader("Expander and gate") }
        item {
            SettingsGroup {
                val ex = d.expander
                SwitchRow("Expander", "Pushes quiet noise further down", ex.enabled, { on -> model.edit { c -> c.copy(dynamics = c.dynamics.copy(expander = c.dynamics.expander.copy(enabled = on))) } })
                if (ex.enabled) {
                    ValueSlider("Threshold", ex.thresholdDb, r.expThresholdDb, ::fmtDb, { v -> model.edit { c -> c.copy(dynamics = c.dynamics.copy(expander = c.dynamics.expander.copy(thresholdDb = v))) } })
                    ValueSlider("Ratio", ex.ratio, r.expRatio, { "1:%.1f".format(it) }, { v -> model.edit { c -> c.copy(dynamics = c.dynamics.copy(expander = c.dynamics.expander.copy(ratio = v))) } })
                }
                val gt = d.gate
                SwitchRow("Gate", "Silences everything below the threshold", gt.enabled, { on -> model.edit { c -> c.copy(dynamics = c.dynamics.copy(gate = c.dynamics.gate.copy(enabled = on))) } })
                if (gt.enabled) {
                    ValueSlider("Threshold", gt.thresholdDb, r.gateThresholdDb, ::fmtDb, { v -> model.edit { c -> c.copy(dynamics = c.dynamics.copy(gate = c.dynamics.gate.copy(thresholdDb = v))) } })
                }
            }
        }
        item { SectionHeader("Limiter") }
        item {
            SettingsGroup {
                fun e(f: (uniffi.tonearm_ffi.LimiterConfig) -> uniffi.tonearm_ffi.LimiterConfig) = model.edit { c -> c.copy(limiter = f(c.limiter)) }
                SwitchRow("True-peak limiter", "Keeps peaks below the ceiling, including between samples", l.enabled, { on -> e { it.copy(enabled = on) } })
                if (l.enabled) {
                    ValueSlider("Ceiling", l.ceilingDb, r.ceilingDb, { "%.1f dBTP".format(it) }, { v -> e { it.copy(ceilingDb = v) } })
                    ValueSlider("Release", l.releaseMs, r.limiterReleaseMs, ms, { v -> e { it.copy(releaseMs = v) } })
                    ValueSlider("Look-ahead", l.lookaheadMs, r.lookaheadMs, { "%.1f ms".format(it) }, { v -> e { it.copy(lookaheadMs = v) } })
                }
            }
        }
    }
}

// ---- spatial ---------------------------------------------------------------

@Composable
private fun SpatialPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val sp = s.config.spatial
    val r = model.ranges
    fun e(f: (uniffi.tonearm_ffi.SpatialConfig) -> uniffi.tonearm_ffi.SpatialConfig) = model.edit { c -> c.copy(spatial = f(c.spatial)) }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Spatial", onBack) }
        item { SectionHeader("Crossfeed") }
        item {
            SettingsGroup {
                val cf = sp.crossfeed
                SwitchRow("Crossfeed", "Blends a little of each channel into the other for easier headphone listening", cf.enabled, { on -> e { it.copy(crossfeed = it.crossfeed.copy(enabled = on)) } })
                if (cf.enabled) {
                    ChoiceRow(
                        "Amount",
                        listOf(CrossfeedPreset.LIGHT to "Light", CrossfeedPreset.MEDIUM to "Medium", CrossfeedPreset.STRONG to "Strong", CrossfeedPreset.CUSTOM to "Custom"),
                        cf.preset,
                    ) { p -> e { it.copy(crossfeed = it.crossfeed.copy(preset = p)) } }
                    if (cf.preset == CrossfeedPreset.CUSTOM) {
                        ValueSlider("Cut-off", cf.cutoffHz, r.crossfeedHz, ::fmtHz, { v -> e { it.copy(crossfeed = it.crossfeed.copy(cutoffHz = v)) } }, spoken = ::spokenHz)
                        ValueSlider("Feed level", cf.feedDb, r.crossfeedDb, ::fmtDb, { v -> e { it.copy(crossfeed = it.crossfeed.copy(feedDb = v)) } }, spoken = ::spokenDb)
                    }
                }
            }
        }
        item { SectionHeader("Stereo") }
        item {
            SettingsGroup {
                ChoiceRow(
                    "Virtualizer",
                    listOf(VirtualizerMode.OFF to "Off", VirtualizerMode.BINAURAL to "Headphones", VirtualizerMode.TRANSAURAL to "Speakers"),
                    sp.virtualizer,
                ) { m -> e { it.copy(virtualizer = m) } }
                if (sp.virtualizer != VirtualizerMode.OFF) {
                    ValueSlider("Strength", sp.virtualizerStrength, r.strength, { "${(it * 100).roundToInt()} %" }, { v -> e { it.copy(virtualizerStrength = v) } })
                }
                ValueSlider("Width", sp.width, r.width, { "${(it * 100).roundToInt()} %" }, { v -> e { it.copy(width = v) } }, enabled = !sp.mono)
                ValueSlider(
                    "Balance", sp.balance, r.balance,
                    { b -> if (abs(b) < 0.005f) "Centre" else if (b < 0) "L ${(-b * 100).roundToInt()}" else "R ${(b * 100).roundToInt()}" },
                    { v -> e { it.copy(balance = v) } },
                )
                SwitchRow("Mono", "Both ears hear the same signal", sp.mono, { on -> e { it.copy(mono = on) } })
            }
        }
        item { SectionHeader("Volume boost") }
        item {
            SettingsGroup {
                ValueSlider(
                    "Boost", s.config.boostMb, r.boostMb, { fmtDb(it / 100f) }, { v -> model.edit { c -> c.copy(boostMb = v) } },
                    spoken = { spokenDb(it / 100f) },
                )
                Text(
                    "The limiter catches peaks a boost would clip.",
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(horizontal = Space.lg, vertical = Space.sm),
                )
            }
        }
    }
}

// ---- ReplayGain ------------------------------------------------------------

@Composable
private fun ReplayGainPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val rg = s.config.replaygain
    val r = model.ranges
    fun e(f: (uniffi.tonearm_ffi.ReplayGainConfig) -> uniffi.tonearm_ffi.ReplayGainConfig) = model.edit { c -> c.copy(replaygain = f(c.replaygain)) }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("ReplayGain", onBack) }
        item {
            Text(
                "Plays tracks at the same loudness using the gain stored in their tags.",
                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = Space.lg),
            )
        }
        item {
            SettingsGroup {
                ReplayGainMode.entries.forEach { m ->
                    Row(
                        Modifier.fillMaxWidth().clickable { e { it.copy(mode = m) } }.heightIn(min = 56.dp).padding(horizontal = Space.lg),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        androidx.compose.material3.RadioButton(selected = rg.mode == m, onClick = null)
                        Spacer(Modifier.width(Space.md))
                        Text(rgLabel(m), style = MaterialTheme.typography.bodyLarge)
                    }
                }
            }
        }
        item {
            SettingsGroup {
                ChoiceRow("Reference", listOf(Normalisation.RG2 to "ReplayGain 2 (−18 LUFS)", Normalisation.R128 to "EBU R128 (−23 LUFS)"), rg.target) { t -> e { it.copy(target = t) } }
                ValueSlider("Preamp", rg.preampDb, r.rgPreampDb, ::fmtDb, { v -> e { it.copy(preampDb = v) } }, spoken = ::spokenDb)
                ValueSlider("Untagged tracks", rg.fallbackDb, r.rgFallbackDb, ::fmtDb, { v -> e { it.copy(fallbackDb = v) } }, spoken = ::spokenDb)
                SwitchRow("Prevent clipping", "Uses the stored peak to keep loud tracks from clipping", rg.preventClipping, { on -> e { it.copy(preventClipping = on) } })
            }
        }
    }
}

// ---- speed and pitch -------------------------------------------------------

@Composable
private fun SpeedPage(s: DspState, model: SoundModel, onBack: (() -> Unit)?) {
    val r = model.ranges
    var speed by remember(s.speed) { mutableFloatStateOf(s.speed) }
    var pitch by remember(s.pitch) { mutableFloatStateOf(s.pitch) }
    fun apply() = model.call("Couldn't change speed") { setPlaybackSpeed(speed, pitch) }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Speed & pitch", onBack) }
        item {
            Column(Modifier.fillMaxWidth().padding(Space.xl), horizontalAlignment = Alignment.CenterHorizontally) {
                Text("%.2f×".format(speed), style = LocalExtraType.current.numericLarge, color = MaterialTheme.colorScheme.primary)
                Text(
                    if (pitch == 0f) "Pitch unchanged" else "Pitch %+.1f semitones".format(pitch),
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        item {
            SettingsGroup {
                ValueSlider("Speed", speed, r.speed, { "%.2f×".format(it) }, { speed = it; apply() })
                ValueSlider("Pitch", pitch, r.pitchSemitones, { if (it == 0f) "0 st" else "%+.1f st".format(it) }, { pitch = it; apply() })
                Row(Modifier.padding(horizontal = Space.lg, vertical = Space.sm), horizontalArrangement = Arrangement.spacedBy(Space.sm)) {
                    listOf(0.75f, 1f, 1.25f, 1.5f, 2f).forEach { v ->
                        androidx.compose.material3.FilterChip(
                            selected = abs(speed - v) < 0.001f, onClick = { speed = v; apply() },
                            label = { Text("%.2g×".format(v)) }, modifier = Modifier.heightIn(min = 48.dp),
                        )
                    }
                }
                TextButton(onClick = { speed = 1f; pitch = 0f; apply() }, modifier = Modifier.padding(horizontal = Space.sm)) { Text("Reset") }
            }
        }
        item { SectionHeader("Silence") }
        item {
            SettingsGroup {
                ChoiceRow(
                    "Skip silence", listOf(SkipSilence.OFF to "Off", SkipSilence.ON to "On", SkipSilence.AUDIOBOOKS_ONLY to "Audiobooks"), s.skipSilence,
                ) { m -> model.call("Couldn't change skip silence") { setSkipSilence(m) } }
            }
        }
        item { SectionHeader("Transitions") }
        item {
            val t = s.transitions
            fun e(f: (uniffi.tonearm_ffi.TransitionSettings) -> uniffi.tonearm_ffi.TransitionSettings) =
                model.call("Couldn't change transitions") { setTransitionSettings(f(t)) }
            val fade = Range(0f, 12000f, 0f, 250f)
            val transport = Range(0f, 2000f, 200f, 50f)
            SettingsGroup {
                SwitchRow("Crossfade", "Overlaps the end of a track with the next", t.crossfade, { on -> e { it.copy(crossfade = on) } })
                SwitchRow("Smart fades", "Shortens fades when a track already ends quietly", t.smart, { on -> e { it.copy(smart = on) } })
                ValueSlider("Fade in", t.fadeInMs.toFloat(), fade, { "%.1f s".format(it / 1000) }, { v -> e { it.copy(fadeInMs = v.toUInt()) } })
                ValueSlider("Fade out", t.fadeOutMs.toFloat(), fade, { "%.1f s".format(it / 1000) }, { v -> e { it.copy(fadeOutMs = v.toUInt()) } })
                ValueSlider("Play and pause fade", t.transportFadeMs.toFloat(), transport, { "${it.roundToInt()} ms" }, { v -> e { it.copy(transportFadeMs = v.toUInt()) } })
            }
        }
    }
}
