package dev.tonearm.app.ui.screens

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.tonearm.app.data.Load
import dev.tonearm.app.data.Loaded
import dev.tonearm.app.data.rememberLoad
import dev.tonearm.app.ui.components.AlbumTile
import dev.tonearm.app.ui.components.ArtRef
import dev.tonearm.app.ui.components.Cover
import dev.tonearm.app.ui.components.ErrorState
import dev.tonearm.app.ui.components.Eyebrow
import dev.tonearm.app.ui.components.ListRow
import dev.tonearm.app.ui.components.LocalCore
import dev.tonearm.app.ui.components.MessageState
import dev.tonearm.app.ui.components.SectionHeader
import dev.tonearm.app.ui.components.SkeletonList
import dev.tonearm.app.ui.components.TimeText
import dev.tonearm.app.ui.components.count
import dev.tonearm.app.ui.components.fmtTime
import dev.tonearm.app.ui.theme.ArtistShape
import dev.tonearm.app.ui.theme.LocalExtraType
import dev.tonearm.app.ui.theme.Radius
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TIcons
import kotlinx.coroutines.delay
import uniffi.tonearm_ffi.AlbumItem
import uniffi.tonearm_ffi.AlbumOrder
import uniffi.tonearm_ffi.AlbumPage
import uniffi.tonearm_ffi.ArtistPage
import uniffi.tonearm_ffi.PlaylistPage
import uniffi.tonearm_ffi.ArtistItem
import uniffi.tonearm_ffi.GenreItem
import uniffi.tonearm_ffi.HomeRows
import uniffi.tonearm_ffi.PlaylistItem
import uniffi.tonearm_ffi.SearchGroups
import uniffi.tonearm_ffi.TrackItem
import uniffi.tonearm_ffi.TrackOrder

/** What library screens can ask the app to do. */
class LibraryCallbacks(
    val openAlbum: (Long) -> Unit = {},
    val openArtist: (Long) -> Unit = {},
    val openPlaylist: (Long) -> Unit = {},
    val openGenre: (Long, String) -> Unit = { _, _ -> },
    val play: (List<TrackItem>, Int) -> Unit = { _, _ -> },
    val shuffle: (List<TrackItem>) -> Unit = {},
    val enqueue: (List<TrackItem>, Boolean) -> Unit = { _, _ -> },
    val playAlbum: (Long) -> Unit = {},
    val addServer: () -> Unit = {},
    /** Back from a detail page; null hides the button (two-pane, previews). */
    val back: (() -> Unit)? = null,
)

/** An artist's first letter in the scallop artist shape (artists have no art of their own). */
@Composable
private fun ArtistInitial(name: String) {
    Box(
        Modifier.size(48.dp).clip(ArtistShape).background(MaterialTheme.colorScheme.tertiaryContainer),
        contentAlignment = Alignment.Center,
    ) {
        Text(name.take(1).uppercase(), style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onTertiaryContainer)
    }
}

/** The back button row at the top of a detail page. */
@Composable
private fun DetailBack(cb: LibraryCallbacks) {
    val back = cb.back ?: return
    Row(Modifier.fillMaxWidth().padding(horizontal = Space.xs)) {
        IconButton(onClick = back) { Icon(TIcons.Back, contentDescription = "Back") }
    }
}

/**
 * Room reserved under lists for what floats over them: the mini player, and
 * the Controlling bar while another device is controlled (set by the shell).
 */
val LocalPlayerInset = androidx.compose.runtime.compositionLocalOf { Space.miniPlayer }

/** Bottom padding so the last row clears the mini player (and the Controlling bar). */
val ListEnd: PaddingValues
    @androidx.compose.runtime.Composable get() = PaddingValues(bottom = LocalPlayerInset.current + Space.lg)

/** Shows a [Load]: skeleton, error with retry, or the content. */
@Composable
fun <T> LoadBox(
    loaded: Loaded<T>,
    what: String,
    modifier: Modifier = Modifier,
    skeletonCover: Boolean = true,
    content: @Composable (T) -> Unit,
) {
    when (val s = loaded.state) {
        Load.Loading -> SkeletonList(cover = skeletonCover, modifier = modifier)
        is Load.Failed -> Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            ErrorState(s.message, loaded.retry, what = what)
        }
        is Load.Ready -> content(s.value)
    }
}

@Composable
fun EmptyLibrary(onAdd: () -> Unit, modifier: Modifier = Modifier) {
    MessageState(
        TIcons.Server, "Your library is empty",
        "Connect a Navidrome or Jellyfin server, or add the music on this phone.",
        modifier, action = "Add music", onAction = onAdd,
    )
}

/** A track row: number or cover, title, artist · album, duration, overflow. */
@Composable
fun TrackRow(
    t: TrackItem,
    onClick: () -> Unit,
    cb: LibraryCallbacks,
    number: Int? = null,
    showCover: Boolean = true,
    showAlbum: Boolean = true,
) {
    var menu by remember { mutableStateOf(false) }
    ListRow(
        t.title,
        if (showAlbum && t.album.isNotEmpty()) "${t.artist} · ${t.album}" else t.artist,
        onClick = onClick,
        leading = when {
            number != null -> {
                {
                    Text(
                        "$number", style = LocalExtraType.current.numeric,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.widthIn(min = 24.dp),
                    )
                }
            }
            showCover -> {
                { Cover(t.albumId?.let { ArtRef.Album(it) }, size = 48.dp, placeholder = TIcons.Note) }
            }
            else -> null
        },
        trailing = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                TimeText(t.durationMs)
                Box {
                    IconButton(onClick = { menu = true }) {
                        Icon(TIcons.More, contentDescription = "More for ${t.title}")
                    }
                    DropdownMenu(menu, onDismissRequest = { menu = false }) {
                        DropdownMenuItem({ Text("Play next") }, onClick = { menu = false; cb.enqueue(listOf(t), true) })
                        DropdownMenuItem({ Text("Add to queue") }, onClick = { menu = false; cb.enqueue(listOf(t), false) })
                        t.albumId?.let { id ->
                            DropdownMenuItem({ Text("Go to album") }, onClick = { menu = false; cb.openAlbum(id) })
                        }
                    }
                }
            }
        },
    )
}

// ---- Home ------------------------------------------------------------------

@Composable
fun HomeRoute(cb: LibraryCallbacks, refreshKey: Int) {
    val core = LocalCore.current ?: return
    val rows = rememberLoad(refreshKey) { core.homeRows(20u) }
    HomeScreen(rows, cb)
}

@Composable
fun HomeScreen(rows: Loaded<HomeRows>, cb: LibraryCallbacks) {
    LoadBox(rows, "your library") { h ->
        if (h.trackCount == 0uL) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { EmptyLibrary(cb.addServer) }
            return@LoadBox
        }
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            item("title") {
                Text(
                    "Home",
                    style = MaterialTheme.typography.headlineLarge,
                    modifier = Modifier.padding(horizontal = Space.lg, vertical = Space.lg).semantics { heading() },
                )
            }
            val hero = h.recentlyPlayed.firstOrNull() ?: h.recentlyAdded.firstOrNull()
            if (hero != null) {
                item("hero") { JumpBackIn(hero, cb, resumed = h.recentlyPlayed.isNotEmpty()) }
            }
            if (h.recentlyPlayed.size > 1) {
                item("played") { AlbumCarousel("Recently played", h.recentlyPlayed.drop(1), cb) }
            }
            if (h.recentlyAdded.isNotEmpty()) {
                item("added") { AlbumCarousel("Recently added", h.recentlyAdded, cb) }
            }
            if (h.mostPlayed.isNotEmpty()) {
                item("most") { SectionHeader("Most played") }
                itemsIndexed(h.mostPlayed.take(10), key = { _, t -> "m${t.id}" }) { i, t ->
                    TrackRow(t, { cb.play(h.mostPlayed, i) }, cb)
                }
            }
            item("count") {
                Text(
                    "${count(h.albumCount.toLong(), "album")} · ${count(h.trackCount.toLong(), "track")}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(Space.lg),
                )
            }
        }
    }
}

@Composable
private fun JumpBackIn(a: AlbumItem, cb: LibraryCallbacks, resumed: Boolean) {
    Surface(
        onClick = { cb.openAlbum(a.id) },
        color = MaterialTheme.colorScheme.primaryContainer,
        shape = RoundedCornerShape(Radius.xl),
        modifier = Modifier.fillMaxWidth().padding(horizontal = Space.lg),
    ) {
        Row(Modifier.padding(Space.lg), verticalAlignment = Alignment.CenterVertically) {
            Cover(ArtRef.Album(a.id), size = 120.dp, shape = RoundedCornerShape(Radius.lg))
            Spacer(Modifier.width(Space.lg))
            Column(Modifier.weight(1f)) {
                Eyebrow(if (resumed) "Jump back in" else "New in your library", color = MaterialTheme.colorScheme.onPrimaryContainer)
                Spacer(Modifier.height(Space.xs))
                Text(a.title, style = MaterialTheme.typography.titleLarge, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(a.artist, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Spacer(Modifier.height(Space.md))
                Button(onClick = { cb.playAlbum(a.id) }, modifier = Modifier.heightIn(min = 48.dp)) {
                    Icon(TIcons.Play, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(Space.sm))
                    Text("Play")
                }
            }
        }
    }
}

@Composable
private fun AlbumCarousel(title: String, albums: List<AlbumItem>, cb: LibraryCallbacks) {
    Column {
        SectionHeader(title)
        LazyRow(contentPadding = PaddingValues(horizontal = Space.sm)) {
            items(albums, key = { it.id }) { a ->
                AlbumTile(a.id, a.title, a.artist, { cb.openAlbum(a.id) }, Modifier.width(152.dp))
            }
        }
    }
}

// ---- Library ---------------------------------------------------------------

enum class LibTab(val label: String) { Albums("Albums"), Artists("Artists"), Tracks("Tracks"), Genres("Genres"), Playlists("Playlists") }

@Composable
fun LibraryRoute(cb: LibraryCallbacks, refreshKey: Int, grid: Boolean, setGrid: (Boolean) -> Unit) {
    val core = LocalCore.current ?: return
    var tab by rememberSaveable { mutableIntStateOf(0) }
    var albumOrder by rememberSaveable { mutableStateOf(AlbumOrder.TITLE) }
    var trackOrder by rememberSaveable { mutableStateOf(TrackOrder.TITLE) }
    var desc by rememberSaveable { mutableStateOf(false) }
    val t = LibTab.entries[tab]
    val albums = if (t == LibTab.Albums) rememberLoad(refreshKey, albumOrder, desc) { core.albumsSorted(albumOrder, desc) } else null
    val artists = if (t == LibTab.Artists) rememberLoad(refreshKey) { core.artists() } else null
    val tracks = if (t == LibTab.Tracks) rememberLoad(refreshKey, trackOrder, desc) { core.tracksSorted(trackOrder, desc) } else null
    val genres = if (t == LibTab.Genres) rememberLoad(refreshKey) { core.genres() } else null
    val playlists = if (t == LibTab.Playlists) rememberLoad(refreshKey) { core.playlists() } else null
    LibraryScreen(
        tab = t, onTab = { tab = it.ordinal },
        albums = albums, artists = artists, tracks = tracks, genres = genres, playlists = playlists,
        albumOrder = albumOrder, trackOrder = trackOrder, descending = desc,
        onAlbumOrder = { albumOrder = it }, onTrackOrder = { trackOrder = it }, onDescending = { desc = it },
        grid = grid, setGrid = setGrid, cb = cb,
    )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun LibraryScreen(
    tab: LibTab,
    onTab: (LibTab) -> Unit,
    albums: Loaded<List<AlbumItem>>?,
    artists: Loaded<List<ArtistItem>>?,
    tracks: Loaded<List<TrackItem>>?,
    genres: Loaded<List<GenreItem>>?,
    playlists: Loaded<List<PlaylistItem>>?,
    albumOrder: AlbumOrder,
    trackOrder: TrackOrder,
    descending: Boolean,
    onAlbumOrder: (AlbumOrder) -> Unit,
    onTrackOrder: (TrackOrder) -> Unit,
    onDescending: (Boolean) -> Unit,
    grid: Boolean,
    setGrid: (Boolean) -> Unit,
    cb: LibraryCallbacks,
) {
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.fillMaxWidth().padding(start = Space.lg, end = Space.xs, top = Space.sm), verticalAlignment = Alignment.CenterVertically) {
            Text(
                "Library", style = MaterialTheme.typography.headlineLarge,
                modifier = Modifier.weight(1f).semantics { heading() },
            )
            if (tab == LibTab.Albums || tab == LibTab.Tracks) {
                SortMenu(tab, albumOrder, trackOrder, descending, onAlbumOrder, onTrackOrder, onDescending)
            }
            if (tab == LibTab.Albums) {
                IconButton(onClick = { setGrid(!grid) }) {
                    Icon(if (grid) TIcons.List else TIcons.Grid, contentDescription = if (grid) "Show as list" else "Show as grid")
                }
            }
        }
        PrimaryScrollableTabRow(selectedTabIndex = tab.ordinal, edgePadding = Space.lg, containerColor = Color.Transparent) {
            LibTab.entries.forEach { t ->
                Tab(selected = t == tab, onClick = { onTab(t) }, text = { Text(t.label) })
            }
        }
        val empty: @Composable () -> Unit = {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { EmptyLibrary(cb.addServer) }
        }
        when (tab) {
            LibTab.Albums -> albums?.let { l ->
                LoadBox(l, "albums") { list ->
                    if (list.isEmpty()) empty() else AlbumList(list, grid, cb)
                }
            }
            LibTab.Artists -> artists?.let { l ->
                LoadBox(l, "artists") { list ->
                    if (list.isEmpty()) empty() else LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                        items(list, key = { it.id }) { a ->
                            ListRow(
                                a.name, "${count(a.albumCount.toLong(), "album")} · ${count(a.trackCount.toLong(), "track")}",
                                onClick = { cb.openArtist(a.id) },
                                leading = { ArtistInitial(a.name) },
                            )
                        }
                    }
                }
            }
            LibTab.Tracks -> tracks?.let { l ->
                LoadBox(l, "tracks") { list ->
                    if (list.isEmpty()) empty() else LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                        item("actions") { PlayShuffleRow(list, cb) }
                        itemsIndexed(list, key = { _, t -> t.id }) { i, t -> TrackRow(t, { cb.play(list, i) }, cb) }
                    }
                }
            }
            LibTab.Genres -> genres?.let { l ->
                LoadBox(l, "genres", skeletonCover = false) { list ->
                    if (list.isEmpty()) {
                        MessageState(TIcons.Genre, "No genres", "None of your tracks has a genre tag yet.")
                    } else {
                        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                            items(list, key = { it.id }) { g ->
                                ListRow(
                                    g.name, count(g.trackCount.toLong(), "track"), onClick = { cb.openGenre(g.id, g.name) },
                                    leading = { Icon(TIcons.Genre, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant) },
                                )
                            }
                        }
                    }
                }
            }
            LibTab.Playlists -> playlists?.let { l ->
                LoadBox(l, "playlists", skeletonCover = false) { list ->
                    if (list.isEmpty()) {
                        MessageState(
                            TIcons.Playlist, "No playlists yet",
                            "Playlists from your servers show up here after a sync. You can also save the queue as a playlist from Now Playing.",
                        )
                    } else {
                        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                            items(list, key = { it.id }) { p ->
                                ListRow(
                                    p.name, "${count(p.entries.toLong(), "track")} · ${fmtTime(p.durationMs)}", onClick = { cb.openPlaylist(p.id) },
                                    leading = { Icon(TIcons.Playlist, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant) },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SortMenu(
    tab: LibTab,
    albumOrder: AlbumOrder,
    trackOrder: TrackOrder,
    descending: Boolean,
    onAlbumOrder: (AlbumOrder) -> Unit,
    onTrackOrder: (TrackOrder) -> Unit,
    onDescending: (Boolean) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }) { Icon(TIcons.Sort, contentDescription = "Sort") }
        DropdownMenu(open, onDismissRequest = { open = false }) {
            @Composable
            fun item(label: String, selected: Boolean, onClick: () -> Unit) = DropdownMenuItem(
                text = { Text(label) },
                onClick = { onClick(); open = false },
                trailingIcon = if (selected) ({ Icon(TIcons.Check, contentDescription = "Selected") }) else null,
            )
            if (tab == LibTab.Albums) {
                item("Title", albumOrder == AlbumOrder.TITLE) { onAlbumOrder(AlbumOrder.TITLE) }
                item("Artist", albumOrder == AlbumOrder.ARTIST) { onAlbumOrder(AlbumOrder.ARTIST) }
                item("Year", albumOrder == AlbumOrder.YEAR) { onAlbumOrder(AlbumOrder.YEAR) }
                item("Recently added", albumOrder == AlbumOrder.RECENT) { onAlbumOrder(AlbumOrder.RECENT) }
            } else {
                item("Title", trackOrder == TrackOrder.TITLE) { onTrackOrder(TrackOrder.TITLE) }
                item("Artist", trackOrder == TrackOrder.ARTIST) { onTrackOrder(TrackOrder.ARTIST) }
                item("Album", trackOrder == TrackOrder.ALBUM) { onTrackOrder(TrackOrder.ALBUM) }
                item("Duration", trackOrder == TrackOrder.DURATION) { onTrackOrder(TrackOrder.DURATION) }
                item("Recently added", trackOrder == TrackOrder.RECENT) { onTrackOrder(TrackOrder.RECENT) }
            }
            item("Reverse order", descending) { onDescending(!descending) }
        }
    }
}

@Composable
private fun AlbumList(list: List<AlbumItem>, grid: Boolean, cb: LibraryCallbacks) {
    if (grid) {
        LazyVerticalGrid(
            GridCells.Adaptive(120.dp), Modifier.fillMaxSize(),
            contentPadding = PaddingValues(start = Space.sm, end = Space.sm, bottom = LocalPlayerInset.current + Space.lg),
        ) {
            items(list, key = { it.id }) { a -> AlbumTile(a.id, a.title, a.artist, { cb.openAlbum(a.id) }) }
        }
    } else {
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            items(list, key = { it.id }) { a ->
                ListRow(
                    a.title, listOfNotNull(a.artist, a.year?.toString()).joinToString(" · "),
                    onClick = { cb.openAlbum(a.id) },
                    leading = { Cover(ArtRef.Album(a.id), size = 56.dp) },
                )
            }
        }
    }
}

@Composable
fun PlayShuffleRow(tracks: List<TrackItem>, cb: LibraryCallbacks, modifier: Modifier = Modifier) {
    Row(
        modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.sm),
        horizontalArrangement = Arrangement.spacedBy(Space.sm),
    ) {
        Button(onClick = { cb.play(tracks, 0) }, enabled = tracks.isNotEmpty(), modifier = Modifier.weight(1f).heightIn(min = 48.dp)) {
            Icon(TIcons.Play, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(Space.sm))
            Text("Play")
        }
        FilledTonalButton(onClick = { cb.shuffle(tracks) }, enabled = tracks.isNotEmpty(), modifier = Modifier.weight(1f).heightIn(min = 48.dp)) {
            Icon(TIcons.Shuffle, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(Space.sm))
            Text("Shuffle")
        }
        FilledTonalIconButton(onClick = { cb.enqueue(tracks, false) }, enabled = tracks.isNotEmpty(), modifier = Modifier.size(48.dp)) {
            Icon(TIcons.Queue, contentDescription = "Add all to queue")
        }
    }
}

// ---- details ---------------------------------------------------------------

/** Header of a detail screen: art, serif title, one line of facts. */
@Composable
private fun DetailHeader(
    title: String,
    subtitle: String,
    facts: String,
    art: @Composable () -> Unit,
    onSubtitle: (() -> Unit)? = null,
) {
    Column(Modifier.fillMaxWidth().padding(horizontal = Space.lg, vertical = Space.md), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.widthIn(max = 280.dp).fillMaxWidth(0.7f)) { art() }
        Spacer(Modifier.height(Space.lg))
        Text(
            title, style = MaterialTheme.typography.headlineMedium, maxLines = 3, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.semantics { heading() },
        )
        if (subtitle.isNotEmpty()) {
            Text(
                subtitle, style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.primary,
                modifier = if (onSubtitle != null) {
                    Modifier.clip(RoundedCornerShape(Radius.sm)).clickable(onClick = onSubtitle).heightIn(min = 48.dp).padding(Space.md)
                } else {
                    Modifier.padding(Space.xs)
                },
            )
        }
        Text(facts, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
fun AlbumRoute(id: Long, cb: LibraryCallbacks) {
    val core = LocalCore.current ?: return
    AlbumScreen(id, rememberLoad(id) { core.albumPage(id) }, cb)
}

@Composable
fun AlbumScreen(id: Long, page: Loaded<AlbumPage>, cb: LibraryCallbacks) {
    LoadBox(page, "this album") { p ->
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            item("back") { DetailBack(cb) }
            item("head") {
                DetailHeader(
                    p.album.title, p.album.artist,
                    listOfNotNull(p.album.year?.toString(), count(p.tracks.size, "track"), fmtTime(p.album.durationMs)).joinToString(" · "),
                    art = { Cover(ArtRef.Album(id), shape = RoundedCornerShape(Radius.xl)) },
                )
            }
            item("actions") { PlayShuffleRow(p.tracks, cb) }
            itemsIndexed(p.tracks, key = { _, t -> t.id }) { i, t ->
                TrackRow(t, { cb.play(p.tracks, i) }, cb, number = (t.trackNo?.toInt() ?: (i + 1)), showAlbum = false)
            }
        }
    }
}

@Composable
fun ArtistRoute(id: Long, cb: LibraryCallbacks) {
    val core = LocalCore.current ?: return
    ArtistScreen(rememberLoad(id) { core.artistPage(id) }, cb)
}

@Composable
fun ArtistScreen(page: Loaded<ArtistPage>, cb: LibraryCallbacks) {
    LoadBox(page, "this artist") { p ->
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            item("back") { DetailBack(cb) }
            item("head") {
                DetailHeader(
                    p.artist.name, "", "${count(p.albums.size, "album")} · ${count(p.tracks.size, "track")}",
                    art = { Cover(p.albums.firstOrNull()?.let { ArtRef.Album(it.id) }, shape = ArtistShape, placeholder = TIcons.Artist) },
                )
            }
            item("actions") { PlayShuffleRow(p.tracks, cb) }
            if (p.albums.isNotEmpty()) item("albums") { AlbumCarousel("Albums", p.albums, cb) }
            if (p.tracks.isNotEmpty()) item("tracks-h") { SectionHeader("Tracks") }
            itemsIndexed(p.tracks, key = { _, t -> t.id }) { i, t -> TrackRow(t, { cb.play(p.tracks, i) }, cb) }
        }
    }
}

@Composable
fun PlaylistRoute(id: Long, cb: LibraryCallbacks) {
    val core = LocalCore.current ?: return
    PlaylistScreen(rememberLoad(id) { core.playlistPage(id) }, cb)
}

@Composable
fun PlaylistScreen(page: Loaded<PlaylistPage>, cb: LibraryCallbacks) {
    LoadBox(page, "this playlist") { p ->
        val covers = remember(p) { p.tracks.mapNotNull { it.albumId }.distinct().take(4) }
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            item("back") { DetailBack(cb) }
            item("head") {
                DetailHeader(
                    p.playlist.name, "",
                    listOfNotNull(
                        count(p.tracks.size, "track"), fmtTime(p.playlist.durationMs),
                        if (p.unmatched > 0u) "${p.unmatched} not in your library" else null,
                    ).joinToString(" · "),
                    art = { Mosaic(covers) },
                )
            }
            item("actions") { PlayShuffleRow(p.tracks, cb) }
            if (p.tracks.isEmpty()) item("empty") { MessageState(TIcons.Playlist, "This playlist is empty", "Its tracks are not in your library yet. Sync your servers and look again.") }
            itemsIndexed(p.tracks, key = { i, t -> "$i-${t.id}" }) { i, t -> TrackRow(t, { cb.play(p.tracks, i) }, cb) }
        }
    }
}

/** 2×2 cover mosaic for playlists (one cover when there are fewer than four). */
@Composable
private fun Mosaic(albums: List<Long>) {
    if (albums.size < 4) {
        Cover(albums.firstOrNull()?.let { ArtRef.Album(it) }, shape = RoundedCornerShape(Radius.xl), placeholder = TIcons.Playlist)
        return
    }
    Column(Modifier.clip(RoundedCornerShape(Radius.xl))) {
        for (row in 0..1) Row {
            for (col in 0..1) {
                Box(Modifier.weight(1f)) { Cover(ArtRef.Album(albums[row * 2 + col]), shape = RoundedCornerShape(0.dp)) }
            }
        }
    }
}

@Composable
fun GenreRoute(id: Long, name: String, cb: LibraryCallbacks) {
    val core = LocalCore.current ?: return
    GenreScreen(name, rememberLoad(id) { core.genreTracks(id) }, cb)
}

@Composable
fun GenreScreen(name: String, tracks: Loaded<List<TrackItem>>, cb: LibraryCallbacks) {
    LoadBox(tracks, "this genre") { list ->
        LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
            item("back") { DetailBack(cb) }
            item("head") {
                Column(Modifier.padding(Space.lg)) {
                    Surface(color = MaterialTheme.colorScheme.tertiaryContainer, shape = CircleShape) {
                        Text(
                            name, style = MaterialTheme.typography.headlineMedium,
                            modifier = Modifier.padding(horizontal = Space.xl, vertical = Space.md).semantics { heading() },
                        )
                    }
                    Spacer(Modifier.height(Space.sm))
                    Text(count(list.size, "track"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
            item("actions") { PlayShuffleRow(list, cb) }
            itemsIndexed(list, key = { _, t -> t.id }) { i, t -> TrackRow(t, { cb.play(list, i) }, cb) }
        }
    }
}

// ---- Search ----------------------------------------------------------------

@Composable
fun SearchRoute(cb: LibraryCallbacks, recent: List<String>, onSearched: (String) -> Unit, onClearRecent: () -> Unit) {
    val core = LocalCore.current ?: return
    var query by rememberSaveable { mutableStateOf("") }
    var debounced by remember { mutableStateOf(query) }
    LaunchedEffect(query) {
        delay(150)
        debounced = query.trim()
    }
    val results = if (debounced.isEmpty()) null else rememberLoad(debounced) { core.searchGroups(debounced, 20u) }
    SearchScreen(query, { query = it }, results, recent, onSearched, onClearRecent, cb)
}

@Composable
fun SearchScreen(
    query: String,
    onQuery: (String) -> Unit,
    results: Loaded<SearchGroups>?,
    recent: List<String>,
    onSearched: (String) -> Unit,
    onClearRecent: () -> Unit,
    cb: LibraryCallbacks,
    autoFocus: Boolean = true,
) {
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    // Focus once on first arrival, not again when coming back from a result.
    var focusedOnce by rememberSaveable { mutableStateOf(false) }
    if (autoFocus && !focusedOnce) LaunchedEffect(Unit) { focusedOnce = true; runCatching { focus.requestFocus() } }
    // Remember a search once the user acts on a result.
    val remembering = LibraryCallbacks(
        openAlbum = { onSearched(query); cb.openAlbum(it) },
        openArtist = { onSearched(query); cb.openArtist(it) },
        openPlaylist = cb.openPlaylist,
        openGenre = cb.openGenre,
        play = { l, i -> onSearched(query); cb.play(l, i) },
        shuffle = cb.shuffle,
        enqueue = cb.enqueue,
        playAlbum = cb.playAlbum,
        addServer = cb.addServer,
        back = cb.back,
    )
    Column(Modifier.fillMaxSize()) {
        TextField(
            query, onQuery,
            placeholder = { Text("Artists, albums, tracks") },
            leadingIcon = { Icon(TIcons.Search, contentDescription = null) },
            trailingIcon = if (query.isNotEmpty()) ({ IconButton(onClick = { onQuery("") }) { Icon(TIcons.Close, contentDescription = "Clear search") } }) else null,
            singleLine = true,
            shape = CircleShape,
            colors = TextFieldDefaults.colors(
                focusedIndicatorColor = Color.Transparent, unfocusedIndicatorColor = Color.Transparent,
                focusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                unfocusedContainerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
            ),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = { onSearched(query); keyboard?.hide() }),
            modifier = Modifier.fillMaxWidth().padding(Space.lg).focusRequester(focus),
        )
        if (results == null) {
            if (recent.isEmpty()) {
                MessageState(TIcons.Search, "Search your library", "Find artists, albums and tracks across every server.")
            } else {
                LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                    item { SectionHeader("Recent searches") { TextButtonSmall("Clear", onClearRecent) } }
                    items(recent, key = { it }) { r ->
                        ListRow(r, null, onClick = { onQuery(r) }, leading = { Icon(TIcons.Search, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant) })
                    }
                }
            }
            return@Column
        }
        LoadBox(results, "results") { g ->
            if (g.artists.isEmpty() && g.albums.isEmpty() && g.tracks.isEmpty()) {
                MessageState(TIcons.Search, "Nothing found", "No artist, album or track matches “$query”. Check the spelling or try fewer words.")
                return@LoadBox
            }
            LazyColumn(Modifier.fillMaxSize(), contentPadding = ListEnd) {
                if (g.artists.isNotEmpty()) {
                    item("ah") { SectionHeader("Artists") }
                    items(g.artists, key = { "a${it.id}" }) { a ->
                        ListRow(a.name, count(a.albumCount.toLong(), "album"), onClick = { remembering.openArtist(a.id) },
                            leading = { ArtistInitial(a.name) })
                    }
                }
                if (g.albums.isNotEmpty()) {
                    item("alh") { SectionHeader("Albums") }
                    items(g.albums, key = { "l${it.id}" }) { a ->
                        ListRow(a.title, a.artist, onClick = { remembering.openAlbum(a.id) }, leading = { Cover(ArtRef.Album(a.id), size = 48.dp) })
                    }
                }
                if (g.tracks.isNotEmpty()) {
                    item("th") { SectionHeader("Tracks") }
                    itemsIndexed(g.tracks, key = { _, t -> "t${t.id}" }) { i, t -> TrackRow(t, { remembering.play(g.tracks, i) }, remembering) }
                }
            }
        }
    }
}

@Composable
fun TextButtonSmall(text: String, onClick: () -> Unit) {
    androidx.compose.material3.TextButton(onClick = onClick) { Text(text) }
}

/** Expanded width: the library list beside the open detail. */
@Composable
fun DetailPlaceholder() {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        MessageState(TIcons.Album, "Pick something to open", "Albums, artists and playlists open here.")
    }
}
