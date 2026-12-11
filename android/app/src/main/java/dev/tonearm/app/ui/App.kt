@file:OptIn(ExperimentalSharedTransitionApi::class)

package dev.tonearm.app.ui

import dev.tonearm.app.PbLog
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExperimentalSharedTransitionApi
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import dev.tonearm.app.TonearmApp
import dev.tonearm.app.data.Actions
import dev.tonearm.app.data.rememberLoad
import dev.tonearm.app.rememberArt
import dev.tonearm.app.ui.components.LocalCore
import dev.tonearm.app.ui.components.OfflineBanner
import dev.tonearm.app.ui.screens.AlbumRoute
import dev.tonearm.app.ui.screens.ArtistRoute
import dev.tonearm.app.ui.screens.DetailPlaceholder
import dev.tonearm.app.ui.screens.DevicesRoute
import dev.tonearm.app.ui.screens.GenreRoute
import dev.tonearm.app.ui.screens.HomeRoute
import dev.tonearm.app.ui.screens.LibraryCallbacks
import dev.tonearm.app.ui.screens.LibraryRoute
import dev.tonearm.app.ui.screens.ControllingBar
import dev.tonearm.app.ui.screens.MiniPlayer
import dev.tonearm.app.ui.screens.NowPlayingScreen
import dev.tonearm.app.ui.screens.PlayerCallbacks
import dev.tonearm.app.ui.screens.PlaylistRoute
import dev.tonearm.app.ui.screens.SearchRoute
import dev.tonearm.app.ui.screens.ServersRoute
import dev.tonearm.app.ui.screens.SettingsScreen
import dev.tonearm.app.ui.screens.SoundRoute
import dev.tonearm.app.ui.theme.ArtTheme
import dev.tonearm.app.ui.theme.Motion
import dev.tonearm.app.ui.theme.MotionTheme
import dev.tonearm.app.ui.theme.Space
import dev.tonearm.app.ui.theme.TonearmTheme
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Width classes (Material window size classes, by the dp breakpoints). */
private enum class Width { Compact, Medium, Expanded }

@Composable
fun TonearmRoot(app: TonearmApp) {
    val appearance by app.prefs.appearance.collectAsState()
    TonearmTheme(appearance) {
        CompositionLocalProvider(LocalCore provides app.core) {
            Shell(app)
        }
    }
}

@Composable
private fun Shell(app: TonearmApp) {
    val core = app.core
    val nav = remember { Nav() }
    val snackbar = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val actions = remember { Actions(core, scope, app.player, report = { m -> scope.launch { snackbar.showSnackbar(m) } }) }
    DisposableEffect(app.player) {
        app.player.onError = { m -> scope.launch { snackbar.showSnackbar(m) } }
        onDispose { app.player.onError = null }
    }
    val player by app.player.state.collectAsState()
    val online by app.connectivity.online.collectAsState()
    val route by app.output.route.collectAsState()
    val sleep by app.sleep.mode.collectAsState()
    val recent by app.prefs.recentSearches.collectAsState()
    val appearance by app.prefs.appearance.collectAsState()
    var libraryVersion by remember { mutableIntStateOf(0) }
    var npOpen by remember { mutableStateOf(false) }
    var albumGrid by remember { mutableStateOf(app.prefs.albumGrid) }

    // Follow the player while the UI is visible.
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                app.player.refresh()
                delay(500)
            }
        }
    }

    val lib = remember(nav) {
        fun openDetail(r: Route) {
            if (nav.tab == Tab.Library || nav.tab == Tab.Search || nav.tab == Tab.Home) nav.push(r)
        }
        LibraryCallbacks(
            openAlbum = { openDetail(Route.Album(it)) },
            openArtist = { openDetail(Route.Artist(it)) },
            openPlaylist = { openDetail(Route.Playlist(it)) },
            openGenre = { id, name -> openDetail(Route.Genre(id, name)) },
            play = { list, i -> actions.run("Couldn't play") { playTracks(list.map { it.id }, i.toUInt()) } },
            shuffle = { list -> actions.run("Couldn't shuffle") { playShuffled(list.map { it.id }) } },
            enqueue = { list, next ->
                actions.run("Couldn't add to the queue") { enqueue(list.map { it.id }, next) }
                actions.say(if (next) "Plays next" else "Added to the queue")
            },
            playAlbum = { id -> actions.run("Couldn't play the album") { playTracks(albumTracks(id).map { it.id }, 0u) } },
            addServer = { nav.open(Tab.Settings, Route.Servers) },
            back = { nav.pop() },
        )
    }
    val pcb = remember(nav) {
        PlayerCallbacks(
            send = { c ->
                PbLog.i("ui", "send ${PbLog.describe(c)}")
                actions.run("The player didn't respond") { command(c) }
            },
            open = { npOpen = true },
            close = { npOpen = false },
            openSound = { npOpen = false; nav.open(Tab.Settings, Route.Sound) },
            openDevices = { npOpen = false; nav.open(Tab.Settings, Route.Devices) },
            setSleep = { app.sleep.set(it) },
            saveQueue = { name -> actions.fetch("Couldn't save the playlist", { saveQueueAsPlaylist(name) }) { actions.say("Saved “$name”"); libraryVersion++ } },
            playHere = { actions.run("Couldn't move playback here") { playHere() } },
            stopControlling = { actions.run("Couldn't disconnect") { controlLocal() } },
        )
    }

    // Predictive back for the back stack: the screen slides with the gesture.
    val backProgress = remember { Animatable(0f) }
    PredictiveBackHandler(enabled = nav.canPop && !npOpen) { events ->
        try {
            events.collect { backProgress.snapTo(it.progress) }
            nav.pop()
        } catch (e: CancellationException) {
            backProgress.animateTo(0f)
            throw e
        }
        backProgress.snapTo(0f)
    }
    // Now Playing scales down with the gesture and collapses into the mini player.
    val npBack = remember { Animatable(0f) }
    PredictiveBackHandler(enabled = npOpen) { events ->
        try {
            events.collect { npBack.snapTo(it.progress) }
            npOpen = false
        } catch (e: CancellationException) {
            npBack.animateTo(0f)
            throw e
        }
        npBack.snapTo(0f)
    }

    SharedTransitionLayout {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val width = when {
                maxWidth >= 840.dp -> Width.Expanded
                maxWidth >= 600.dp && maxHeight >= 480.dp -> Width.Medium
                else -> Width.Compact
            }
            val useBar = width == Width.Compact
            Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.surface) {
                Row(Modifier.fillMaxSize()) {
                    if (!useBar) {
                        NavigationRail(
                            containerColor = MaterialTheme.colorScheme.surfaceContainer,
                            windowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Start + WindowInsetsSides.Vertical),
                        ) {
                            Spacer(Modifier.weight(1f))
                            Tab.entries.forEach { t ->
                                NavigationRailItem(
                                    selected = nav.tab == t, onClick = { nav.select(t) },
                                    icon = { Icon(t.icon, contentDescription = null) }, label = { Text(t.label) },
                                )
                            }
                            Spacer(Modifier.weight(1f))
                        }
                    }
                    Column(Modifier.weight(1f).fillMaxHeight()) {
                        Box(
                            Modifier
                                .weight(1f)
                                .fillMaxWidth()
                                .windowInsetsPadding(
                                    WindowInsets.safeDrawing.only(
                                        WindowInsetsSides.Top + WindowInsetsSides.End +
                                            (if (useBar) WindowInsetsSides.Start else WindowInsetsSides.Start),
                                    ),
                                ),
                        ) {
                            Column(Modifier.fillMaxSize()) {
                                if (!online) OfflineBanner()
                                Box(
                                    Modifier.weight(1f).graphicsLayer {
                                        val p = backProgress.value
                                        translationX = p * 48.dp.toPx()
                                        alpha = 1f - p * 0.3f
                                    },
                                ) {
                                    // Lists leave room for the Controlling bar too.
                                    CompositionLocalProvider(
                                        dev.tonearm.app.ui.screens.LocalPlayerInset provides
                                            Space.miniPlayer + if (player.controlling != null) 72.dp else 0.dp,
                                    ) {
                                        Content(
                                            nav, width, lib, actions, libraryVersion, { libraryVersion++ },
                                            albumGrid, { albumGrid = it; app.prefs.albumGrid = it },
                                            recent, app, appearance,
                                        )
                                    }
                                }
                            }
                            // Mini player floats over content, above the bar; while
                            // another device is controlled, a bar says which one.
                            androidx.compose.animation.AnimatedVisibility(
                                !npOpen && (player.np.hasItem || player.controlling != null),
                                enter = fadeIn(), exit = fadeOut(),
                                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = Space.sm),
                            ) {
                                Column(verticalArrangement = Arrangement.spacedBy(Space.xs)) {
                                    player.controlling?.let { ControllingBar(it, pcb) }
                                    MiniPlayer(
                                        player, pcb,
                                        coverModifier = Modifier.sharedElement(rememberSharedContentState("cover"), this@AnimatedVisibility),
                                    )
                                }
                            }
                            SnackbarHost(
                                snackbar,
                                Modifier.align(Alignment.BottomCenter)
                                    .padding(bottom = Space.miniPlayer + if (player.controlling != null) 72.dp else 0.dp),
                            )
                        }
                        if (useBar) {
                            NavigationBar(containerColor = MaterialTheme.colorScheme.surfaceContainer) {
                                Tab.entries.forEach { t ->
                                    NavigationBarItem(
                                        selected = nav.tab == t, onClick = { nav.select(t) },
                                        icon = { Icon(t.icon, contentDescription = null) }, label = { Text(t.label) },
                                    )
                                }
                            }
                        }
                    }
                }
            }
            AnimatedVisibility(
                npOpen,
                enter = slideInVertically { it / 3 } + fadeIn(),
                exit = slideOutVertically { it / 3 } + fadeOut(),
            ) {
                val art = rememberArt(player.np.title + player.np.album, 128) { core.currentArt(128u) }
                ArtTheme(art) {
                    NowPlayingScreen(
                        player, route, sleep, app.sleep.minutesLeft(), pcb,
                        modifier = Modifier.graphicsLayer {
                            val p = npBack.value
                            val s = 1f - p * 0.1f
                            scaleX = s; scaleY = s
                            translationY = p * 64.dp.toPx()
                            shape = androidx.compose.foundation.shape.RoundedCornerShape((p * 32).dp)
                            clip = p > 0f
                        },
                        coverModifier = Modifier.sharedElement(rememberSharedContentState("cover"), this@AnimatedVisibility),
                    )
                }
            }
        }
    }
}

@Composable
private fun Content(
    nav: Nav,
    width: Width,
    lib: LibraryCallbacks,
    actions: Actions,
    libraryVersion: Int,
    libraryChanged: () -> Unit,
    albumGrid: Boolean,
    setGrid: (Boolean) -> Unit,
    recent: List<String>,
    app: TonearmApp,
    appearance: dev.tonearm.app.ui.theme.Appearance,
) {
    val top = nav.top
    val back: () -> Unit = { nav.pop() }
    // Keeps each page's saveable state (search query, scroll) while it is
    // off screen, so going back or switching tabs returns to it as it was.
    val saved = rememberSaveableStateHolder()

    @Composable
    fun root(t: Tab) = when (t) {
        Tab.Home -> HomeRoute(lib, libraryVersion)
        Tab.Library -> LibraryRoute(lib, libraryVersion, albumGrid, setGrid)
        Tab.Search -> SearchRoute(lib, recent, app.prefs::addRecentSearch, app.prefs::clearRecentSearches)
        Tab.Settings -> {
            val core = LocalCore.current
            val sources = rememberLoad(libraryVersion) { core?.sources().orEmpty() }
            val route by app.output.route.collectAsState()
            SettingsScreen(
                appearance, app.prefs::setAppearance,
                openSound = { if (nav.top != Route.Sound) nav.replaceOrPush(Route.Sound, width == Width.Expanded) },
                openServers = { nav.replaceOrPush(Route.Servers, width == Width.Expanded) },
                openDevices = { nav.replaceOrPush(Route.Devices, width == Width.Expanded) },
                soundSummary = "Settings for ${route.label}",
                sourcesSummary = (sources.state as? dev.tonearm.app.data.Load.Ready)?.value?.let { s ->
                    if (s.isEmpty()) "Add Navidrome or Jellyfin" else s.joinToString(", ") { it.name }
                } ?: "Navidrome and Jellyfin",
            )
        }
    }

    @Composable
    fun pageBody(t: Tab, r: Route) {
        when (r) {
            Route.Root -> root(t)
            is Route.Album -> AlbumRoute(r.id, lib)
            is Route.Artist -> ArtistRoute(r.id, lib)
            is Route.Playlist -> PlaylistRoute(r.id, lib)
            is Route.Genre -> GenreRoute(r.id, r.name, lib)
            Route.Sound -> MotionTheme(Motion.Standard) { SoundRoute(null, actions, back, onOpen = { nav.push(Route.SoundEditor(it)) }) }
            is Route.SoundEditor -> MotionTheme(Motion.Standard) { SoundRoute(r.page, actions, back, onOpen = {}) }
            Route.Servers -> MotionTheme(Motion.Standard) { ServersRoute(actions, back, libraryChanged) }
            Route.Devices -> MotionTheme(Motion.Standard) { DevicesRoute(actions, back) }
        }
    }

    @Composable
    fun page(t: Tab, r: Route) = saved.SaveableStateProvider("$t/$r") { pageBody(t, r) }

    // List and detail side by side on expanded widths.
    val twoPane = width == Width.Expanded && (nav.tab == Tab.Library || nav.tab == Tab.Settings)
    if (twoPane) {
        Row(Modifier.fillMaxSize()) {
            Box(Modifier.width(400.dp).fillMaxHeight()) { saved.SaveableStateProvider("${nav.tab}/root") { root(nav.tab) } }
            VerticalDivider()
            Box(Modifier.weight(1f).fillMaxHeight()) {
                if (top == Route.Root) {
                    if (nav.tab == Tab.Library) DetailPlaceholder() else SoundRoute(null, actions, null, onOpen = { nav.push(Route.SoundEditor(it)) })
                } else {
                    AnimatedContent(nav.tab to top, transitionSpec = { fadeIn() togetherWith fadeOut() }, label = "detail") { (t, r) -> page(t, r) }
                }
            }
        }
        return
    }
    AnimatedContent(
        nav.tab to top,
        transitionSpec = {
            if (initialState.first != targetState.first) {
                fadeIn() togetherWith fadeOut()
            } else if (nav.forward) {
                (slideInHorizontally { it / 4 } + fadeIn()) togetherWith (slideOutHorizontally { -it / 8 } + fadeOut())
            } else {
                (slideInHorizontally { -it / 8 } + fadeIn()) togetherWith (slideOutHorizontally { it / 4 } + fadeOut())
            }
        },
        label = "nav",
    ) { (t, r) -> page(t, r) }
}

/** On expanded widths, picking another settings page replaces the open one. */
private fun Nav.replaceOrPush(r: Route, replace: Boolean) {
    if (replace && top != Route.Root) replaceTop(r) else push(r)
}
