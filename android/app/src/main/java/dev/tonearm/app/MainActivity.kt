package dev.tonearm.app

import android.Manifest
import android.content.ComponentName
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.platform.LocalContext
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.foundation.isSystemInDarkTheme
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.AlbumItem
import uniffi.tonearm_ffi.Command
import uniffi.tonearm_ffi.Core
import uniffi.tonearm_ffi.DeviceItem
import uniffi.tonearm_ffi.NowPlaying
import uniffi.tonearm_ffi.QueueEntry
import uniffi.tonearm_ffi.RepeatMode
import uniffi.tonearm_ffi.SourceItem
import uniffi.tonearm_ffi.SourceKind
import uniffi.tonearm_ffi.TrackItem

class MainActivity : ComponentActivity() {
    private var controller: MediaController? = null

    @Deprecated("Activity result API is used for the in-app request; this covers the startup one.")
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        val images = permissions.indexOf(PhoneMusic.imagePermission)
        if (images >= 0 && grantResults.getOrNull(images) == PackageManager.PERMISSION_GRANTED) {
            coversAllowed(application.tonearm.core)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val missing = buildList {
            if (Build.VERSION.SDK_INT >= 33 &&
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            ) add(Manifest.permission.POST_NOTIFICATIONS)
            // Phone music added before covers needed their own permission.
            if (PhoneMusic.granted(this@MainActivity) && !PhoneMusic.imagesGranted(this@MainActivity)) {
                PhoneMusic.imagePermission?.let { add(it) }
            }
        }
        if (missing.isNotEmpty()) requestPermissions(missing.toTypedArray(), 1)
        val core = application.tonearm.core
        setContent {
            val scheme = if (isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()
            MaterialTheme(colorScheme = scheme) {
                Surface(Modifier.fillMaxSize().background(scheme.background)) {
                    App(core)
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        // Connecting a controller starts the playback service and its session.
        val token = SessionToken(this, ComponentName(this, PlaybackService::class.java))
        val future = MediaController.Builder(this, token).buildAsync()
        future.addListener({ controller = runCatching { future.get() }.getOrNull() }, mainExecutor)
    }

    override fun onStop() {
        controller?.release()
        controller = null
        super.onStop()
    }
}

private fun fmt(ms: ULong): String {
    val s = (ms / 1000uL).toLong()
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, (s / 60) % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

private enum class Tab(val label: String) { Library("Library"), Queue("Queue"), Devices("Devices"), Servers("Sources") }

@Composable
private fun App(core: Core) {
    var tab by remember { mutableStateOf(Tab.Library) }
    var np by remember { mutableStateOf<NowPlaying?>(null) }
    var queue by remember { mutableStateOf<List<QueueEntry>>(emptyList()) }
    var status by remember { mutableStateOf("") }
    var controlling by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    // Poll the player twice a second (also moves the position).
    LaunchedEffect(Unit) {
        while (true) {
            val (n, q) = withContext(Dispatchers.Default) { core.nowPlaying() to core.queue() }
            np = n
            queue = q
            controlling = withContext(Dispatchers.Default) { core.controlling() }
            delay(500)
        }
    }
    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
        Column(Modifier.weight(1f)) {
            when (tab) {
                Tab.Library -> LibraryScreen(core) { status = it }
                Tab.Queue -> QueueScreen(core, queue)
                Tab.Devices -> DevicesScreen(core) { status = it }
                Tab.Servers -> ServersScreen(core) { status = it }
            }
        }
        if (status.isNotEmpty()) {
            Text(status, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 12.dp))
        }
        controlling?.let { name ->
            Row(
                Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.primaryContainer).padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Controlling $name", fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f), maxLines = 1)
                TextButton(onClick = {
                    scope.launch(Dispatchers.IO) {
                        runCatching { core.playHere() }.onFailure { status = "Cannot move playback: ${it.message}" }
                    }
                }) { Text("Play here") }
                TextButton(onClick = { scope.launch(Dispatchers.Default) { core.controlLocal() } }) { Text("Back") }
            }
        }
        np?.let { NowPlayingBar(core, it) }
        NavigationBar {
            Tab.entries.forEach { t ->
                NavigationBarItem(selected = tab == t, onClick = { tab = t }, icon = {}, label = { Text(t.label) })
            }
        }
    }
}

@Composable
private fun NowPlayingBar(core: Core, np: NowPlaying) {
    val scope = rememberCoroutineScope()
    fun send(c: Command) = scope.launch(Dispatchers.Default) { runCatching { core.command(c) } }
    Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceVariant).padding(horizontal = 12.dp, vertical = 6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (np.hasItem) {
                Cover("np-${np.title}-${np.album}", 48.dp) { core.currentArt(300u) }
                Spacer(Modifier.width(10.dp))
            }
            Column {
                Text(
                    if (np.hasItem) np.title else "Nothing playing",
                    fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (np.artist.isNotEmpty()) Text(np.artist, style = MaterialTheme.typography.bodySmall, maxLines = 1)
            }
        }
        if (np.durationMs > 0uL) {
            var dragging by remember { mutableStateOf<Float?>(null) }
            Slider(
                value = dragging ?: np.positionMs.toFloat().coerceAtMost(np.durationMs.toFloat()),
                valueRange = 0f..np.durationMs.toFloat(),
                onValueChange = { dragging = it },
                onValueChangeFinished = {
                    dragging?.let { send(Command.Seek(it.toLong().toULong())) }
                    dragging = null
                },
            )
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Text(fmt(np.positionMs), style = MaterialTheme.typography.bodySmall)
                Text(fmt(np.durationMs), style = MaterialTheme.typography.bodySmall)
            }
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly, verticalAlignment = Alignment.CenterVertically) {
            TextButton(onClick = { send(Command.SetShuffle(!np.shuffle)) }) { Text(if (np.shuffle) "Shuffle ✓" else "Shuffle") }
            TextButton(onClick = { send(Command.Previous) }) { Text("⏮") }
            Button(onClick = { send(Command.Toggle) }) { Text(if (np.playing) "⏸" else "▶") }
            TextButton(onClick = { send(Command.Next) }) { Text("⏭") }
            TextButton(onClick = {
                val next = when (np.repeat) { RepeatMode.OFF -> RepeatMode.ALL; RepeatMode.ALL -> RepeatMode.ONE; RepeatMode.ONE -> RepeatMode.OFF }
                send(Command.SetRepeat(next))
            }) { Text(when (np.repeat) { RepeatMode.OFF -> "Repeat"; RepeatMode.ALL -> "Repeat all"; RepeatMode.ONE -> "Repeat one" }) }
        }
    }
}

@Composable
private fun LibraryScreen(core: Core, setStatus: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var albums by remember { mutableStateOf<List<AlbumItem>>(emptyList()) }
    var open by remember { mutableStateOf<AlbumItem?>(null) }
    var tracks by remember { mutableStateOf<List<TrackItem>>(emptyList()) }
    var query by remember { mutableStateOf("") }
    var searchResults by remember { mutableStateOf<List<TrackItem>?>(null) }
    var reload by remember { mutableIntStateOf(0) }
    LaunchedEffect(reload) {
        albums = withContext(Dispatchers.IO) { runCatching { core.albums() }.getOrDefault(emptyList()) }
    }
    LaunchedEffect(open) {
        val a = open ?: return@LaunchedEffect
        tracks = withContext(Dispatchers.IO) { runCatching { core.albumTracks(a.id) }.getOrDefault(emptyList()) }
    }
    BackHandler(enabled = open != null || searchResults != null) {
        open = null
        searchResults = null
    }
    fun play(list: List<TrackItem>, i: Int) = scope.launch(Dispatchers.IO) {
        runCatching { core.playTracks(list.map { it.id }, i.toUInt()) }.onFailure { setStatus(it.message ?: "Cannot play") }
    }

    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(
                value = query, onValueChange = { query = it }, singleLine = true,
                label = { Text("Search") }, modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(8.dp))
            Button(onClick = {
                val q = query
                scope.launch { searchResults = withContext(Dispatchers.IO) { runCatching { core.search(q) }.getOrDefault(emptyList()) } }
            }) { Text("Go") }
        }
        val list = searchResults
        val album = open
        when {
            list != null -> TrackList("Search: $query", list, ::play)
            album != null -> Column {
                Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Cover("big-${album.id}", 120.dp) { core.albumArt(album.id, 600u) }
                    Spacer(Modifier.width(16.dp))
                    Column {
                        Text(album.title, style = MaterialTheme.typography.titleLarge, maxLines = 3)
                        Text(listOfNotNull(album.artist, album.year?.toString()).joinToString(" · "), style = MaterialTheme.typography.bodyMedium)
                    }
                }
                TrackList("${album.trackCount} tracks", tracks, ::play)
            }
            albums.isEmpty() -> Column(Modifier.padding(16.dp)) {
                Text("Your library is empty.")
                Text("Add a Navidrome or Jellyfin server in Servers, then sync.", style = MaterialTheme.typography.bodySmall)
                TextButton(onClick = { reload++ }) { Text("Refresh") }
            }
            else -> LazyColumn {
                items(albums, key = { it.id }) { a ->
                    Row(
                        Modifier.fillMaxWidth().clickable { open = a }.padding(horizontal = 16.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Cover(a.id, 56.dp) { core.albumArt(a.id, 160u) }
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f)) {
                            Text(a.title, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Text(
                                listOfNotNull(a.artist, a.year?.toString(), "${a.trackCount} tracks").joinToString(" · "),
                                style = MaterialTheme.typography.bodySmall, maxLines = 1,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun TrackList(title: String, tracks: List<TrackItem>, play: (List<TrackItem>, Int) -> Unit) {
    Column {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f), maxLines = 2)
            if (tracks.isNotEmpty()) Button(onClick = { play(tracks, 0) }) { Text("Play all") }
        }
        LazyColumn {
            itemsIndexed(tracks) { i, t ->
                Row(Modifier.fillMaxWidth().clickable { play(tracks, i) }.padding(horizontal = 16.dp, vertical = 10.dp)) {
                    Text((t.trackNo ?: (i + 1).toUInt()).toString(), modifier = Modifier.width(32.dp), style = MaterialTheme.typography.bodySmall)
                    Column(Modifier.weight(1f)) {
                        Text(t.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(t.artist, style = MaterialTheme.typography.bodySmall, maxLines = 1)
                    }
                    Text(fmt(t.durationMs), style = MaterialTheme.typography.bodySmall)
                }
            }
        }
    }
}

@Composable
private fun QueueScreen(core: Core, queue: List<QueueEntry>) {
    val scope = rememberCoroutineScope()
    if (queue.isEmpty()) {
        Text("The queue is empty.", modifier = Modifier.padding(16.dp))
        return
    }
    LazyColumn {
        items(queue, key = { it.uid }) { q ->
            Row(
                Modifier.fillMaxWidth()
                    .background(if (q.current) MaterialTheme.colorScheme.secondaryContainer else MaterialTheme.colorScheme.background)
                    .clickable { scope.launch(Dispatchers.Default) { runCatching { core.command(Command.Jump(q.uid)) } } }
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text((if (q.current) "▶ " else "") + q.title, fontWeight = if (q.current) FontWeight.Bold else FontWeight.Normal, maxLines = 1)
                    Text(q.artist, style = MaterialTheme.typography.bodySmall, maxLines = 1)
                }
                TextButton(onClick = { scope.launch(Dispatchers.Default) { runCatching { core.command(Command.Remove(q.uid)) } } }) { Text("✕") }
            }
        }
    }
}

@Composable
private fun ServersScreen(core: Core, setStatus: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var sources by remember { mutableStateOf<List<SourceItem>>(emptyList()) }
    var reload by remember { mutableIntStateOf(0) }
    var busy by remember { mutableStateOf(false) }
    var kind by remember { mutableStateOf(SourceKind.NAVIDROME) }
    var name by remember { mutableStateOf("") }
    var url by remember { mutableStateOf("") }
    var user by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var folders by remember { mutableStateOf<List<String>>(emptyList()) }
    val context = LocalContext.current
    LaunchedEffect(reload) {
        sources = withContext(Dispatchers.IO) { runCatching { core.sources() }.getOrDefault(emptyList()) }
        folders = withContext(Dispatchers.IO) { core.musicFolders() }
    }
    fun syncAll() = scope.launch {
        busy = true
        setStatus("Syncing…")
        val lines = withContext(Dispatchers.IO) { core.syncAll() }
        setStatus(lines.joinToString("\n").ifEmpty { "Nothing to sync" })
        busy = false
        reload++
    }

    fun addPhoneMusic() = scope.launch {
        val found = withContext(Dispatchers.IO) { PhoneMusic.folders(context) }
        if (found.isEmpty()) {
            setStatus("No music found on this phone")
            return@launch
        }
        withContext(Dispatchers.IO) { found.forEach { runCatching { core.addMusicFolder(it) } } }
        reload++
        syncAll()
    }
    val askPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
        if (PhoneMusic.imagePermission?.let { result[it] } == true) coversAllowed(core)
        if (PhoneMusic.granted(context)) addPhoneMusic() else setStatus("Permission to read music was refused")
    }

    LazyColumn(Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item { Text("Music on this phone", style = MaterialTheme.typography.titleLarge) }
        items(folders) { f -> Text(f, style = MaterialTheme.typography.bodySmall) }
        item {
            Button(enabled = !busy, onClick = {
                if (PhoneMusic.granted(context) && PhoneMusic.imagesGranted(context)) addPhoneMusic()
                else askPermission.launch(PhoneMusic.permissions)
            }) { Text(if (folders.isEmpty()) "Find music on this phone" else "Look for more music") }
        }
        item { HorizontalDivider() }
        item { Text("Servers", style = MaterialTheme.typography.titleLarge) }
        items(sources, key = { it.id }) { s ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("${s.name} (${s.kind})", fontWeight = FontWeight.SemiBold)
                    Text("${s.trackCount} tracks · ${s.lastSync}", style = MaterialTheme.typography.bodySmall)
                }
                TextButton(onClick = {
                    scope.launch(Dispatchers.IO) { runCatching { core.removeSource(s.id) }; reload++ }
                }) { Text("Remove") }
            }
        }
        item {
            Button(onClick = { syncAll() }, enabled = !busy && (sources.isNotEmpty() || folders.isNotEmpty())) { Text("Sync now") }
        }
        item { HorizontalDivider() }
        item { Text("Add a server", style = MaterialTheme.typography.titleMedium) }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChip(selected = kind == SourceKind.NAVIDROME, onClick = { kind = SourceKind.NAVIDROME }, label = { Text("Navidrome") })
                FilterChip(selected = kind == SourceKind.JELLYFIN, onClick = { kind = SourceKind.JELLYFIN }, label = { Text("Jellyfin") })
            }
        }
        item { OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
        item {
            OutlinedTextField(
                url, { url = it }, label = { Text("Server URL (http://192.168.1.10:4533)") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
            )
        }
        item { OutlinedTextField(user, { user = it }, label = { Text("Username") }, singleLine = true, modifier = Modifier.fillMaxWidth()) }
        item {
            OutlinedTextField(
                password, { password = it }, label = { Text("Password") }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password), modifier = Modifier.fillMaxWidth(),
            )
        }
        item {
            Button(enabled = !busy && url.isNotBlank(), onClick = {
                val (k, n, u, us, p) = listOf(kind, name, url.trim(), user.trim(), password)
                scope.launch {
                    busy = true
                    setStatus("Connecting…")
                    val result = withContext(Dispatchers.IO) {
                        runCatching { core.addSource(k as SourceKind, n as String, u as String, us as String, p as String) }
                    }
                    password = ""
                    result.onSuccess {
                        setStatus("Added: $it")
                        busy = false
                        reload++
                        syncAll()
                    }.onFailure {
                        setStatus("Cannot add the server: ${it.message}")
                        busy = false
                    }
                }
            }) { Text("Add and sync") }
        }
    }
}

@Composable
private fun DevicesScreen(core: Core, setStatus: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var devices by remember { mutableStateOf<List<DeviceItem>>(emptyList()) }
    var me by remember { mutableStateOf("") }
    var hub by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    var address by remember { mutableStateOf("") }
    var pairCode by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        while (true) {
            withContext(Dispatchers.IO) {
                devices = core.devices()
                hub = core.hubStatus()
                me = core.remoteInfo()?.let { "${it.name}  (${it.id})" } ?: "remote control is starting…"
            }
            delay(2000)
        }
    }
    fun io(label: String, block: () -> String) = scope.launch {
        busy = true
        setStatus("$label…")
        val r = withContext(Dispatchers.IO) { runCatching(block) }
        setStatus(r.getOrElse { "$label failed: ${it.message}" })
        busy = false
    }

    LazyColumn(Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item { Text("Devices", style = MaterialTheme.typography.titleLarge) }
        item { Text("This phone: $me", style = MaterialTheme.typography.bodySmall) }
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Button(onClick = {
                    scope.launch { code = withContext(Dispatchers.IO) { runCatching { core.allowPairing() }.getOrDefault("") } }
                }) { Text("Allow pairing") }
                Spacer(Modifier.width(12.dp))
                if (code.isNotEmpty()) Text("Code: ${code.take(3)} ${code.drop(3)}", style = MaterialTheme.typography.titleMedium)
            }
        }
        item { Text("Hub: $hub", style = MaterialTheme.typography.bodyMedium) }
        items(devices, key = { it.id + it.name }) { d ->
            Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
                Text(
                    (if (d.online) "● " else "○ ") + d.name + (if (d.isHub) "  (hub)" else "") + (if (!d.paired) "  · not paired" else ""),
                    fontWeight = FontWeight.SemiBold,
                )
                val sub = listOf(d.kind, d.detail.ifEmpty { d.address }).filter { it.isNotEmpty() }.joinToString(" · ")
                if (sub.isNotEmpty()) Text(sub, style = MaterialTheme.typography.bodySmall)
                Row {
                    val controllable = d.paired && !d.isHub && d.id.isNotEmpty()
                    if (controllable) {
                        TextButton(enabled = !busy, onClick = { io("Connecting") { "Controlling " + core.controlDevice(d.id) } }) { Text("Control") }
                        TextButton(enabled = !busy, onClick = { io("Moving playback") { "Playing on " + core.playThere(d.id) } }) { Text("Play there") }
                    }
                    if (d.paired && d.id.isNotEmpty()) {
                        TextButton(enabled = !busy, onClick = { scope.launch(Dispatchers.IO) { core.forgetDevice(d.id) } }) { Text("Forget") }
                    } else if (!d.paired && d.address.isNotEmpty()) {
                        TextButton(onClick = { address = d.address }) { Text("Pair…") }
                    }
                }
                HorizontalDivider()
            }
        }
        item { Text("Pair with a hub or device", style = MaterialTheme.typography.titleMedium) }
        item {
            OutlinedTextField(
                address, { address = it }, label = { Text("Address (e.g. 192.168.178.155:47130)") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri), modifier = Modifier.fillMaxWidth(),
            )
        }
        item {
            OutlinedTextField(
                pairCode, { pairCode = it }, label = { Text("Code shown on the other device") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number), modifier = Modifier.fillMaxWidth(),
            )
        }
        item {
            Button(enabled = !busy && address.isNotBlank() && pairCode.isNotBlank(), onClick = {
                val (a, c) = address.trim() to pairCode.trim()
                pairCode = ""
                io("Pairing") {
                    val d = core.pairDevice(a, c)
                    "Paired with ${d.name}" + if (d.isHub) " (hub)" else ""
                }
            }) { Text("Pair") }
        }
    }
}

/** Covers stored as image files became readable: look again for missing ones. */
fun coversAllowed(core: Core) {
    Thread {
        core.retryMissingArt()
        android.os.Handler(android.os.Looper.getMainLooper()).post { ArtCache.retryMissing() }
    }.start()
}
