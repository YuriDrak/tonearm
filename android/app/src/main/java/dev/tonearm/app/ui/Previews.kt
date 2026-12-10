package dev.tonearm.app.ui

import android.content.res.Configuration
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.tooling.preview.Preview
import dev.tonearm.app.data.Load
import dev.tonearm.app.data.Loaded
import dev.tonearm.app.data.OutputRoute
import dev.tonearm.app.data.PlayerUi
import dev.tonearm.app.data.SleepTimer
import dev.tonearm.app.ui.components.ErrorState
import dev.tonearm.app.ui.components.OfflineBanner
import dev.tonearm.app.ui.screens.AddServerForm
import dev.tonearm.app.ui.screens.AlbumScreen
import dev.tonearm.app.ui.screens.ArtistScreen
import dev.tonearm.app.ui.screens.CurveView
import dev.tonearm.app.ui.screens.EmptyLibrary
import dev.tonearm.app.ui.screens.GenreScreen
import dev.tonearm.app.ui.screens.HomeScreen
import dev.tonearm.app.ui.screens.LibTab
import dev.tonearm.app.ui.screens.LibraryCallbacks
import dev.tonearm.app.ui.screens.LibraryScreen
import dev.tonearm.app.ui.screens.MiniPlayer
import dev.tonearm.app.ui.screens.NowPlayingScreen
import dev.tonearm.app.ui.screens.PlayerCallbacks
import dev.tonearm.app.ui.screens.PlaylistScreen
import dev.tonearm.app.ui.screens.QueueList
import dev.tonearm.app.ui.screens.SearchScreen
import dev.tonearm.app.ui.screens.SettingsScreen
import dev.tonearm.app.ui.screens.ValueSlider
import dev.tonearm.app.ui.screens.fmtDb
import dev.tonearm.app.ui.theme.Appearance
import dev.tonearm.app.ui.theme.TonearmTheme
import uniffi.tonearm_ffi.AlbumItem
import uniffi.tonearm_ffi.AlbumOrder
import uniffi.tonearm_ffi.AlbumPage
import uniffi.tonearm_ffi.ArtistItem
import uniffi.tonearm_ffi.ArtistPage
import uniffi.tonearm_ffi.CurvePoint
import uniffi.tonearm_ffi.HomeRows
import uniffi.tonearm_ffi.NowPlaying
import uniffi.tonearm_ffi.PlaylistItem
import uniffi.tonearm_ffi.PlaylistPage
import uniffi.tonearm_ffi.QueueEntry
import uniffi.tonearm_ffi.Range
import uniffi.tonearm_ffi.RepeatMode
import uniffi.tonearm_ffi.SearchGroups
import uniffi.tonearm_ffi.TrackItem
import uniffi.tonearm_ffi.TrackOrder
import kotlin.math.exp
import kotlin.math.ln
import kotlin.math.pow

/**
 * Every screen in light, dark, 200 % font and a compact 320 dp width
 * (docs/android-ui.md §9). Previews use sample data and no core, so art
 * shows its placeholder; device screenshots cover the rest.
 */
@Preview(name = "light", widthDp = 411, heightDp = 891, showBackground = true)
@Preview(name = "dark", widthDp = 411, heightDp = 891, uiMode = Configuration.UI_MODE_NIGHT_YES, showBackground = true)
@Preview(name = "font 200%", widthDp = 411, heightDp = 891, fontScale = 2f, showBackground = true)
@Preview(name = "compact", widthDp = 320, heightDp = 640, showBackground = true)
annotation class ScreenPreviews

@Composable
private fun P(content: @Composable () -> Unit) {
    TonearmTheme(Appearance(dynamicColor = false)) {
        Surface(color = MaterialTheme.colorScheme.surface) { content() }
    }
}

private fun <T> ready(v: T) = Loaded(Load.Ready(v)) {}

private object Sample {
    val albums = listOf(
        AlbumItem(1, "Kind of Blue", "Miles Davis", 1959, 5u, 2_760_000uL),
        AlbumItem(2, "In a Silent Way", "Miles Davis", 1969, 2u, 2_280_000uL),
        AlbumItem(3, "Mingus Ah Um", "Charles Mingus", 1959, 9u, 2_850_000uL),
        AlbumItem(4, "Time Out", "The Dave Brubeck Quartet", 1959, 7u, 2_310_000uL),
    )
    val tracks = listOf(
        TrackItem(10, "So What", "Miles Davis", "Kind of Blue", 1, 562_000uL, 1u),
        TrackItem(11, "Freddie Freeloader", "Miles Davis", "Kind of Blue", 1, 586_000uL, 2u),
        TrackItem(12, "Blue in Green", "Miles Davis", "Kind of Blue", 1, 337_000uL, 3u),
        TrackItem(13, "All Blues", "Miles Davis", "Kind of Blue", 1, 693_000uL, 4u),
        TrackItem(14, "Flamenco Sketches", "Miles Davis", "Kind of Blue", 1, 566_000uL, 5u),
    )
    val artist = ArtistItem(5, "Miles Davis", 2u, 7u)
    val home = HomeRows(albums.take(2), albums, tracks, 4u, 23uL)
    val np = NowPlaying(
        hasItem = true, title = "Blue in Green", artist = "Miles Davis", album = "Kind of Blue",
        playing = true, buffering = false, positionMs = 121_000uL, durationMs = 337_000uL, volume = 1.0,
        shuffle = false, repeat = RepeatMode.ALL, index = 2u, queueLength = 5u,
    )
    val queue = tracks.mapIndexed { i, t -> QueueEntry("u$i", t.title, t.artist, t.durationMs, i == 2) }
    val player = PlayerUi(np, queue, null)
    val route = OutputRoute("bt:00:11", "WH-1000XM4", OutputRoute.Kind.Bluetooth)
    val curve = (0 until 120).map { i ->
        val hz = 20f * 1000f.pow(i / 119f)
        val db = 4f * exp(-(ln(hz / 60f)).pow(2)) - 2.5f * exp(-(ln(hz / 3000f) * 1.5f).pow(2))
        CurvePoint(hz, db)
    }
}

private val cb = LibraryCallbacks()

@ScreenPreviews
@Composable
fun HomePreview() = P { HomeScreen(ready(Sample.home), cb) }

@ScreenPreviews
@Composable
fun HomeLoadingPreview() = P { HomeScreen(Loaded(Load.Loading) {}, cb) }

@ScreenPreviews
@Composable
fun HomeEmptyPreview() = P { EmptyLibrary({}) }

@ScreenPreviews
@Composable
fun ErrorPreview() = P { ErrorState("Connection refused (192.168.1.10:4533)", {}, what = "your library") }

@ScreenPreviews
@Composable
fun OfflinePreview() = P { Column { OfflineBanner(); HomeScreen(ready(Sample.home), cb) } }

@ScreenPreviews
@Composable
fun LibraryAlbumsPreview() = P {
    LibraryScreen(
        LibTab.Albums, {}, ready(Sample.albums), null, null, null, null,
        AlbumOrder.TITLE, TrackOrder.TITLE, false, {}, {}, {}, grid = true, setGrid = {}, cb = cb,
    )
}

@ScreenPreviews
@Composable
fun LibraryTracksPreview() = P {
    LibraryScreen(
        LibTab.Tracks, {}, null, null, ready(Sample.tracks), null, null,
        AlbumOrder.TITLE, TrackOrder.TITLE, false, {}, {}, {}, grid = false, setGrid = {}, cb = cb,
    )
}

@ScreenPreviews
@Composable
fun AlbumPreview() = P { AlbumScreen(1, ready(AlbumPage(Sample.albums[0], Sample.tracks)), cb) }

@ScreenPreviews
@Composable
fun ArtistPreview() = P { ArtistScreen(ready(ArtistPage(Sample.artist, Sample.albums.take(2), Sample.tracks)), cb) }

@ScreenPreviews
@Composable
fun PlaylistPreview() = P {
    PlaylistScreen(ready(PlaylistPage(PlaylistItem(7, "Late night", 5u, 2_744_000uL), Sample.tracks, 2u)), cb)
}

@ScreenPreviews
@Composable
fun GenrePreview() = P { GenreScreen("Jazz", ready(Sample.tracks), cb) }

@ScreenPreviews
@Composable
fun SearchRecentPreview() = P { SearchScreen("", {}, null, listOf("miles", "coltrane"), {}, {}, cb, autoFocus = false) }

@ScreenPreviews
@Composable
fun SearchResultsPreview() = P {
    SearchScreen("blue", {}, ready(SearchGroups(listOf(Sample.artist), Sample.albums.take(1), Sample.tracks.take(3))), emptyList(), {}, {}, cb, autoFocus = false)
}

@ScreenPreviews
@Composable
fun NowPlayingPreview() = P { NowPlayingScreen(Sample.player, Sample.route, SleepTimer.Mode.Off, null, PlayerCallbacks()) }

@ScreenPreviews
@Composable
fun NowPlayingBufferingPreview() = P {
    NowPlayingScreen(
        Sample.player.copy(np = Sample.np.copy(playing = false, buffering = true)), Sample.route,
        SleepTimer.Mode.EndOfTrack, null, PlayerCallbacks(),
    )
}

@ScreenPreviews
@Composable
fun MiniPlayerPreview() = P { MiniPlayer(Sample.player, PlayerCallbacks()) }

@ScreenPreviews
@Composable
fun QueuePreview() = P { QueueList(Sample.queue, PlayerCallbacks()) }

@ScreenPreviews
@Composable
fun SettingsPreview() = P {
    SettingsScreen(Appearance(), {}, {}, {}, {}, "Settings for Phone speaker", "Navidrome at home")
}

@ScreenPreviews
@Composable
fun AddServerPreview() = P { AddServerForm { _, _, _, _, _, _ -> } }

@ScreenPreviews
@Composable
fun SoundControlsPreview() = P {
    Column {
        CurveView(
            Sample.curve,
            handles = listOf(31f, 62f, 125f, 250f, 500f, 1000f, 2000f, 4000f, 8000f, 16000f).zip(listOf(3f, 4f, 2f, 0f, 0f, -1f, -2f, -2.5f, -1f, 0f)),
            active = 1, onDrag = { _, _ -> }, description = "Equaliser curve",
        )
        ValueSlider("62 Hz", 4f, Range(-15f, 15f, 0f, 0.5f), ::fmtDb, {})
        ValueSlider("Preamp", -4.5f, Range(-24f, 12f, 0f, 0.5f), ::fmtDb, {})
    }
}
