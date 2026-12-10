package dev.tonearm.app.ui

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.vector.ImageVector
import dev.tonearm.app.ui.theme.TIcons

/** Top-level destinations, in bar order. */
enum class Tab(val label: String, val icon: ImageVector) {
    Home("Home", TIcons.Home),
    Library("Library", TIcons.Library),
    Search("Search", TIcons.Search),
    Settings("Settings", TIcons.Settings),
}

/** Sound editors under the Sound hub. */
enum class SoundPage(val title: String) {
    Graphic("Graphic EQ"),
    Parametric("Parametric EQ"),
    Dynamics("Dynamics"),
    Spatial("Spatial"),
    ReplayGain("ReplayGain"),
    Speed("Speed & pitch"),
}

/** A screen in a destination's back stack. */
sealed interface Route {
    data object Root : Route
    data class Album(val id: Long) : Route
    data class Artist(val id: Long) : Route
    data class Playlist(val id: Long) : Route
    data class Genre(val id: Long, val name: String) : Route
    data object Sound : Route
    data class SoundEditor(val page: SoundPage) : Route
    data object Servers : Route
    data object Devices : Route

    /** Library details open in the second pane on expanded widths. */
    val isLibraryDetail: Boolean get() = this is Album || this is Artist || this is Playlist || this is Genre
}

/**
 * Our own typed back stacks, one per destination (docs/android-ui.md §8):
 * reselecting the active destination pops to its root.
 */
@Stable
class Nav {
    var tab by mutableStateOf(Tab.Home)
        private set
    private val stacks = Tab.entries.associateWith { mutableStateListOf<Route>(Route.Root) }

    /** Whether the last change went deeper (for the transition direction). */
    var forward by mutableStateOf(true)
        private set

    val stack: List<Route> get() = stacks.getValue(tab)
    val top: Route get() = stack.last()
    val canPop: Boolean get() = stack.size > 1 || tab != Tab.Home

    fun select(t: Tab) {
        forward = true
        if (t == tab) {
            val s = stacks.getValue(t)
            while (s.size > 1) s.removeAt(s.lastIndex)
        } else {
            tab = t
        }
    }

    fun push(r: Route) {
        forward = true
        val s = stacks.getValue(tab)
        if (s.last() != r) s.add(r)
    }

    /** Replaces the top (list-detail: picking another item). */
    fun replaceTop(r: Route) {
        val s = stacks.getValue(tab)
        if (s.size > 1) s[s.lastIndex] = r else s.add(r)
    }

    /** Goes to a route under another destination (e.g. Now Playing → Sound). */
    fun open(t: Tab, r: Route) {
        tab = t
        push(r)
    }

    fun pop(): Boolean {
        forward = false
        val s = stacks.getValue(tab)
        return when {
            s.size > 1 -> { s.removeAt(s.lastIndex); true }
            tab != Tab.Home -> { tab = Tab.Home; true }
            else -> false
        }
    }
}
