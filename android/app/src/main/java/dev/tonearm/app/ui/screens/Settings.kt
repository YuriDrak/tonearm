package dev.tonearm.app.ui.screens

import android.content.Intent
import android.net.Uri
import android.provider.Settings as AndroidSettings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.tonearm.app.BuildConfig
import dev.tonearm.app.PhoneMusic
import dev.tonearm.app.data.Actions
import dev.tonearm.app.data.Load
import dev.tonearm.app.data.rememberLoad
import dev.tonearm.app.ui.components.ListRow
import dev.tonearm.app.ui.components.LoadingIndicator
import dev.tonearm.app.ui.components.LocalCore
import dev.tonearm.app.ui.components.MessageState
import dev.tonearm.app.ui.components.SectionHeader
import dev.tonearm.app.ui.theme.Appearance
import dev.tonearm.app.ui.theme.LocalExtraType
import dev.tonearm.app.ui.theme.Radius
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TIcons
import dev.tonearm.app.ui.theme.ThemeMode
import dev.tonearm.app.ui.theme.rememberHaptics
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.DeviceItem
import uniffi.tonearm_ffi.SourceItem
import uniffi.tonearm_ffi.SourceKind

/** A grouped surface for settings rows (tonal, no shadow). */
@Composable
fun SettingsGroup(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        shape = RoundedCornerShape(Radius.xl),
        modifier = modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.xs),
    ) { Column(Modifier.padding(vertical = Space.xs)) { content() } }
}

@Composable
fun SwitchRow(title: String, summary: String?, checked: Boolean, onChange: (Boolean) -> Unit, enabled: Boolean = true) {
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 64.dp)
            .padding(horizontal = Space.lg, vertical = Space.sm)
            .semantics(mergeDescendants = true) {
                toggleableState = ToggleableState(checked)
            },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            if (summary != null) Text(summary, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Spacer(Modifier.width(Space.md))
        Switch(checked, onChange, enabled = enabled)
    }
}

@Composable
fun PageTitle(text: String, onBack: (() -> Unit)?, actions: @Composable () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().padding(start = if (onBack == null) Space.lg else Space.xs, end = Space.xs, top = Space.sm, bottom = Space.xs),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (onBack != null) {
            IconButton(onClick = onBack) { Icon(TIcons.Back, contentDescription = "Back") }
            Spacer(Modifier.width(Space.xs))
        }
        Text(
            text,
            style = if (onBack == null) MaterialTheme.typography.headlineLarge else MaterialTheme.typography.titleLarge,
            modifier = Modifier.weight(1f).semantics { heading() },
            maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
        actions()
    }
}

// ---- Settings --------------------------------------------------------------

@Composable
fun SettingsScreen(
    appearance: Appearance,
    setAppearance: (Appearance) -> Unit,
    openSound: () -> Unit,
    openServers: () -> Unit,
    openDevices: () -> Unit,
    soundSummary: String,
    sourcesSummary: String,
) {
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Settings", null) }
        item {
            SettingsGroup {
                ListRow("Sound", soundSummary, onClick = openSound, leading = { Icon(TIcons.Tune, null) }, trailing = { Icon(TIcons.ChevronRight, null) })
                ListRow("Servers and music", sourcesSummary, onClick = openServers, leading = { Icon(TIcons.Server, null) }, trailing = { Icon(TIcons.ChevronRight, null) })
                ListRow("Devices", "Remote control and the hub", onClick = openDevices, leading = { Icon(TIcons.Devices, null) }, trailing = { Icon(TIcons.ChevronRight, null) })
            }
        }
        item { SectionHeader("Appearance") }
        item {
            SettingsGroup {
                Column(Modifier.padding(horizontal = Space.lg, vertical = Space.sm)) {
                    Text("Theme", style = MaterialTheme.typography.bodyLarge)
                    Spacer(Modifier.height(Space.sm))
                    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                        ThemeMode.entries.forEachIndexed { i, m ->
                            SegmentedButton(
                                selected = appearance.mode == m,
                                onClick = { setAppearance(appearance.copy(mode = m)) },
                                shape = SegmentedButtonDefaults.itemShape(i, ThemeMode.entries.size),
                            ) { Text(m.name) }
                        }
                    }
                }
                SwitchRow(
                    "Colours from wallpaper", "When off, Tonearm uses its own amber. Album art always tints Now Playing.",
                    appearance.dynamicColor, { setAppearance(appearance.copy(dynamicColor = it)) },
                    enabled = android.os.Build.VERSION.SDK_INT >= 31,
                )
            }
        }
        item { SectionHeader("About") }
        item {
            SettingsGroup {
                ListRow("Tonearm ${BuildConfig.VERSION_NAME}", "Navidrome and Jellyfin player")
            }
        }
    }
}

// ---- Servers ---------------------------------------------------------------

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ServersRoute(actions: Actions, onBack: () -> Unit, onChanged: () -> Unit) {
    val core = LocalCore.current ?: return
    val context = LocalContext.current
    var reload by remember { mutableIntStateOf(0) }
    val sources = rememberLoad(reload) { core.sources() }
    val folders = rememberLoad(reload) { core.musicFolders() }
    var syncing by remember { mutableStateOf(false) }
    var adding by remember { mutableStateOf(false) }
    var rationale by remember { mutableStateOf(false) }
    var denied by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf<SourceItem?>(null) }
    var quality by remember { mutableStateOf<SourceItem?>(null) }
    val scope = rememberCoroutineScope()

    fun sync() {
        syncing = true
        actions.fetch("Sync failed", { syncAll() }, failed = { syncing = false }) { lines ->
            syncing = false
            actions.say(lines.lastOrNull() ?: "Nothing to sync")
            reload++
            onChanged()
        }
    }

    fun addPhoneMusic() = scope.launch {
        val found = withContext(Dispatchers.IO) { PhoneMusic.folders(context) }
        if (found.isEmpty()) {
            actions.say("No music found on this phone")
            return@launch
        }
        withContext(Dispatchers.IO) { found.forEach { runCatching { core.addMusicFolder(it) } } }
        reload++
        sync()
    }

    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
        if (PhoneMusic.imagePermission?.let { result[it] } == true) {
            scope.launch(Dispatchers.IO) { core.retryMissingArt() }
            dev.tonearm.app.ArtCache.retryMissing()
        }
        if (PhoneMusic.granted(context)) addPhoneMusic() else denied = true
    }

    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item {
            PageTitle("Servers and music", onBack) {
                if (syncing) {
                    LoadingIndicator(Modifier.padding(Space.md), size = 24.dp, label = "Syncing")
                } else {
                    TextButton(onClick = { sync() }) { Text("Sync now") }
                }
            }
        }
        item { SectionHeader("Servers") }
        item {
            when (val s = sources.state) {
                Load.Loading -> LoadingIndicator(Modifier.padding(Space.xl))
                is Load.Failed -> dev.tonearm.app.ui.components.ErrorState(s.message, sources.retry, what = "servers")
                is Load.Ready -> SettingsGroup {
                    if (s.value.isEmpty()) {
                        ListRow("No servers yet", "Add a Navidrome or Jellyfin server to stream your library.", supportingLines = 3)
                    }
                    s.value.forEach { src ->
                        ListRow(
                            src.name,
                            "${kindLabel(src.kind)} · ${dev.tonearm.app.ui.components.count(src.trackCount.toLong(), "track")} · " +
                                "${qualityLabel(src.streamKbps)} · ${src.lastSync.ifEmpty { "never synced" }}",
                            onClick = { quality = src },
                            supportingLines = 2,
                            leading = { Icon(TIcons.Server, null) },
                            trailing = {
                                IconButton(onClick = { removing = src }) { Icon(TIcons.Delete, contentDescription = "Remove ${src.name}") }
                            },
                        )
                    }
                    Box(Modifier.padding(Space.lg)) {
                        Button(onClick = { adding = true }, modifier = Modifier.heightIn(min = 48.dp)) {
                            Icon(TIcons.Add, null, Modifier.size(18.dp)); Spacer(Modifier.width(Space.sm)); Text("Add a server")
                        }
                    }
                }
            }
        }
        item { SectionHeader("Music on this phone") }
        item {
            SettingsGroup {
                val list = (folders.state as? Load.Ready)?.value.orEmpty()
                list.forEach { f -> ListRow(f.substringAfterLast('/').ifEmpty { f }, f, leading = { Icon(TIcons.Folder, null) }) }
                if (denied) {
                    ListRow(
                        "Permission needed", "Tonearm can't see music files without it. Allow “Music and audio” in the app settings.",
                        leading = { Icon(TIcons.Warning, null, tint = MaterialTheme.colorScheme.error) },
                    )
                }
                Row(Modifier.padding(Space.lg), horizontalArrangement = Arrangement.spacedBy(Space.sm)) {
                    FilledTonalButton(
                        onClick = {
                            if (PhoneMusic.granted(context) && PhoneMusic.imagesGranted(context)) addPhoneMusic() else rationale = true
                        },
                        modifier = Modifier.heightIn(min = 48.dp),
                    ) { Text(if (list.isEmpty()) "Find music on this phone" else "Look for more") }
                    if (denied) {
                        OutlinedButton(onClick = {
                            context.startActivity(
                                Intent(AndroidSettings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null)),
                            )
                        }, modifier = Modifier.heightIn(min = 48.dp)) { Text("App settings") }
                    }
                }
            }
        }
    }

    if (rationale) {
        AlertDialog(
            onDismissRequest = { rationale = false },
            icon = { Icon(TIcons.Folder, null) },
            title = { Text("Let Tonearm read your music?") },
            text = {
                Text(
                    "Tonearm looks for audio files and the cover images next to them. " +
                        "Nothing leaves your phone.",
                )
            },
            confirmButton = { TextButton(onClick = { rationale = false; ask.launch(PhoneMusic.permissions) }) { Text("Continue") } },
            dismissButton = { TextButton(onClick = { rationale = false }) { Text("Not now") } },
        )
    }
    quality?.let { src ->
        AlertDialog(
            onDismissRequest = { quality = null },
            title = { Text("Stream quality") },
            text = {
                Column {
                    Text(
                        "On a slow connection the server can convert music to MP3 as it plays: " +
                            "it starts much sooner and uses less data, at lower fidelity. " +
                            "Applies from the next song.",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Spacer(Modifier.height(Space.md))
                    listOf(0u, 320u, 192u, 128u).forEach { kbps ->
                        Row(
                            Modifier.fillMaxWidth().clickable {
                                quality = null
                                actions.run("Couldn't change the quality") { setSourceQuality(src.id, kbps) }
                                scope.launch { delay(200); reload++ }
                            }.heightIn(min = 48.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            androidx.compose.material3.RadioButton(selected = src.streamKbps == kbps, onClick = null)
                            Spacer(Modifier.width(Space.md))
                            Text(qualityLabel(kbps), style = MaterialTheme.typography.bodyLarge)
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { quality = null }) { Text("Close") } },
        )
    }
    removing?.let { src ->
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text("Remove ${src.name}?") },
            text = { Text("Its ${src.trackCount} tracks leave your library. The server itself is not changed.") },
            confirmButton = {
                TextButton(onClick = {
                    removing = null
                    actions.run("Couldn't remove ${src.name}") { removeSource(src.id) }
                    scope.launch { delay(300); reload++; onChanged() }
                }) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { removing = null }) { Text("Cancel") } },
        )
    }
    if (adding) {
        ModalBottomSheet(onDismissRequest = { adding = false }) {
            AddServerForm(
                onAdd = { kind, name, url, user, pass, done ->
                    actions.fetch("Couldn't add the server", { addSource(kind, name, url, user, pass) }, failed = done) {
                        done()
                        adding = false
                        actions.say("Added $it")
                        reload++
                        sync()
                    }
                },
            )
        }
    }
}

private fun kindLabel(kind: String) = when (kind.lowercase()) {
    "navidrome", "subsonic" -> "Navidrome"
    "jellyfin" -> "Jellyfin"
    "folder", "local" -> "This phone"
    else -> kind
}

/** Navidrome and Jellyfin only (CLAUDE.md scope). The password is never kept here. */
@Composable
fun AddServerForm(onAdd: (SourceKind, String, String, String, String, () -> Unit) -> Unit) {
    var kind by remember { mutableStateOf(SourceKind.NAVIDROME) }
    var name by remember { mutableStateOf("") }
    var url by remember { mutableStateOf("") }
    var user by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val urlError = url.isNotBlank() && !(url.trim().startsWith("http://") || url.trim().startsWith("https://"))
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.lg).padding(bottom = Space.xl), verticalArrangement = Arrangement.spacedBy(Space.md)) {
        Text("Add a server", style = MaterialTheme.typography.titleLarge, modifier = Modifier.semantics { heading() })
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
            listOf(SourceKind.NAVIDROME to "Navidrome", SourceKind.JELLYFIN to "Jellyfin").forEachIndexed { i, (k, label) ->
                SegmentedButton(selected = kind == k, onClick = { kind = k }, shape = SegmentedButtonDefaults.itemShape(i, 2)) { Text(label) }
            }
        }
        OutlinedTextField(
            url, { url = it }, label = { Text("Server address") },
            placeholder = { Text(if (kind == SourceKind.NAVIDROME) "http://192.168.1.10:4533" else "http://192.168.1.10:8096") },
            isError = urlError,
            supportingText = { if (urlError) Text("Start with http:// or https://") },
            singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(name, { name = it }, label = { Text("Name (optional)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(user, { user = it }, label = { Text("Username") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        OutlinedTextField(
            password, { password = it }, label = { Text("Password") }, singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), modifier = Modifier.fillMaxWidth(),
        )
        Button(
            enabled = !busy && url.isNotBlank() && !urlError,
            onClick = {
                busy = true
                val p = password
                password = ""
                onAdd(kind, name.trim(), url.trim(), user.trim(), p) { busy = false }
            },
            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
        ) {
            if (busy) LoadingIndicator(size = 20.dp, label = "Connecting") else Text("Connect and sync")
        }
    }
}

// ---- Devices ---------------------------------------------------------------

@Composable
fun DevicesRoute(actions: Actions, onBack: () -> Unit) {
    val core = LocalCore.current ?: return
    var devices by remember { mutableStateOf<Load<List<DeviceItem>>>(Load.Loading) }
    var me by remember { mutableStateOf<String?>(null) }
    var hub by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    var pairing by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(Unit) {
        while (true) {
            withContext(Dispatchers.IO) {
                devices = runCatching { core.devices() }.fold({ Load.Ready(it) }, { Load.Failed(it.message ?: "$it") })
                hub = runCatching { core.hubStatus() }.getOrDefault("")
                me = runCatching { core.remoteInfo()?.name }.getOrNull()
            }
            delay(2000)
        }
    }
    val haptics = rememberHaptics()
    LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
        item { PageTitle("Devices", onBack) }
        item {
            SettingsGroup {
                ListRow(me ?: "This phone", if (me == null) "Remote control is starting…" else "Other Tonearm devices can control this one", leading = { Icon(TIcons.Phone, null) })
                Row(Modifier.padding(horizontal = Space.lg, vertical = Space.sm), verticalAlignment = Alignment.CenterVertically) {
                    FilledTonalButton(onClick = {
                        actions.fetch("Couldn't allow pairing", { allowPairing() }) { code = it; haptics.confirm() }
                    }, modifier = Modifier.heightIn(min = 48.dp)) { Text("Allow pairing") }
                    if (code.isNotEmpty()) {
                        Spacer(Modifier.width(Space.lg))
                        Text(
                            "${code.take(3)} ${code.drop(3)}", style = LocalExtraType.current.numericLarge.copy(fontSize = MaterialTheme.typography.headlineMedium.fontSize),
                            modifier = Modifier.semantics { stateDescription = "Pairing code ${code.toList().joinToString(" ")}" },
                        )
                    }
                }
                if (hub.isNotEmpty()) ListRow("Hub", hub.replaceFirstChar { it.uppercase() }, leading = { Icon(TIcons.Server, null) })
            }
        }
        item { SectionHeader("On your network") }
        when (val d = devices) {
            Load.Loading -> item { LoadingIndicator(Modifier.padding(Space.xl)) }
            is Load.Failed -> item { dev.tonearm.app.ui.components.ErrorState(d.message, {}, what = "devices") }
            is Load.Ready -> {
                if (d.value.isEmpty()) {
                    item {
                        MessageState(TIcons.Devices, "No other devices", "Open Tonearm on your computer or start the hub; it shows up here when it's on the same Wi-Fi.")
                    }
                }
                items(d.value, key = { it.id + it.name }) { dev ->
                    DeviceRow(dev, actions, onPair = { pairing = dev.address })
                }
            }
        }
        item {
            Box(Modifier.padding(Space.lg)) {
                OutlinedButton(onClick = { pairing = "" }, modifier = Modifier.heightIn(min = 48.dp)) { Text("Pair by address") }
            }
        }
    }
    pairing?.let { addr ->
        PairDialog(addr, onDismiss = { pairing = null }) { a, c ->
            pairing = null
            actions.fetch("Pairing failed", { pairDevice(a, c) }) { actions.say("Paired with ${it.name}") }
        }
    }
}

@Composable
private fun DeviceRow(d: DeviceItem, actions: Actions, onPair: () -> Unit) {
    SettingsGroup {
        ListRow(
            d.name + if (d.isHub) " (hub)" else "",
            listOf(if (d.online) "Online" else "Offline", if (d.paired) "paired" else "not paired", d.detail.ifEmpty { d.address })
                .filter { it.isNotEmpty() }.joinToString(" · "),
            leading = {
                Box(
                    Modifier.size(10.dp).padding(0.dp).then(
                        Modifier.semantics { stateDescription = if (d.online) "Online" else "Offline" },
                    ),
                ) {
                    Surface(
                        color = if (d.online) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant,
                        shape = CircleShape, modifier = Modifier.fillMaxSize(),
                    ) {}
                }
            },
        )
        // Wraps on narrow screens: a device can have up to five actions.
        @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
        androidx.compose.foundation.layout.FlowRow(Modifier.padding(horizontal = Space.sm), horizontalArrangement = Arrangement.spacedBy(Space.xs)) {
            val controllable = d.paired && !d.isHub && d.id.isNotEmpty()
            if (controllable) {
                TextButton(onClick = { actions.fetch("Couldn't connect", { controlDevice(d.id) }) { actions.say("Controlling $it") } }) { Text("Control") }
                TextButton(onClick = { actions.fetch("Couldn't move playback", { playThere(d.id) }) { actions.say("Playing on $it") } }) { Text("Play there") }
            }
            if (controllable) {
                TextButton(onClick = {
                    actions.fetch("Couldn't share your servers", { shareServers(d.id) }) { actions.say("Shared your servers with $it") }
                }) { Text("Share my servers") }
            }
            if (d.inHub && !d.isHub) {
                TextButton(onClick = { actions.run("Couldn't remove ${d.name} from the hub") { removeFromHub(d.id) } }) { Text("Remove from hub") }
            }
            if (d.paired && d.id.isNotEmpty()) {
                TextButton(onClick = { actions.run("Couldn't forget ${d.name}") { forgetDevice(d.id) } }) { Text("Forget") }
            } else if (!d.paired && d.address.isNotEmpty()) {
                TextButton(onClick = onPair) { Text("Pair…") }
            }
        }
    }
}

@Composable
private fun PairDialog(address: String, onDismiss: () -> Unit, onPair: (String, String) -> Unit) {
    var a by remember { mutableStateOf(address) }
    var c by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Pair a device") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(Space.sm)) {
                Text("Enter the code the other device shows under “Allow pairing”.", style = MaterialTheme.typography.bodyMedium)
                OutlinedTextField(
                    a, { a = it }, label = { Text("Address") }, placeholder = { Text("192.168.1.20:47130") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                )
                OutlinedTextField(
                    c, { c = it.filter(Char::isDigit).take(6) }, label = { Text("Code") }, singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                )
            }
        },
        confirmButton = { TextButton(onClick = { onPair(a.trim(), c) }, enabled = a.isNotBlank() && c.length == 6) { Text("Pair") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

private fun qualityLabel(kbps: UInt) = if (kbps == 0u) "Original quality" else "MP3 $kbps kbps"
