package dev.tonearm.app.data

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.Core
import uniffi.tonearm_ffi.NowPlaying
import uniffi.tonearm_ffi.QueueEntry
import uniffi.tonearm_ffi.RepeatMode

/** What a screen region shows while its data loads. */
sealed interface Load<out T> {
    data object Loading : Load<Nothing>
    data class Ready<T>(val value: T) : Load<T>
    data class Failed(val message: String) : Load<Nothing>
}

/** A load and how to run it again (error states offer "Try again"). */
@Immutable
data class Loaded<T>(val state: Load<T>, val retry: () -> Unit)

/**
 * Runs `block` off the main thread whenever `keys` change or retry is
 * called. Errors become [Load.Failed] with the core's message.
 */
@Composable
fun <T> rememberLoad(vararg keys: Any?, block: suspend () -> T): Loaded<T> {
    var attempt by remember { mutableIntStateOf(0) }
    val state by produceState<Load<T>>(Load.Loading, *keys, attempt) {
        if (value is Load.Failed) value = Load.Loading
        value = withContext(Dispatchers.IO) {
            runCatching { block() }.fold({ Load.Ready(it) }, { Load.Failed(it.userMessage()) })
        }
    }
    return Loaded(state) { attempt++ }
}

/** The player as the UI shows it. */
@Immutable
data class PlayerUi(
    val np: NowPlaying,
    val queue: List<QueueEntry>,
    /** Name of the other device being controlled; null = this phone. */
    val controlling: String?,
) {
    val current: QueueEntry? get() = queue.firstOrNull { it.current }

    companion object {
        val Empty = PlayerUi(
            NowPlaying(
                hasItem = false, title = "", artist = "", album = "", playing = false, buffering = false,
                positionMs = 0uL, durationMs = 0uL, volume = 1.0, shuffle = false, repeat = RepeatMode.OFF,
                index = null, queueLength = 0u,
            ),
            emptyList(),
            null,
        )
    }
}

/**
 * Follows the core's player. The UI polls while it is visible (twice a
 * second, which also moves the position) and after every command.
 */
class PlayerModel(private val core: Core) {
    private val _state = MutableStateFlow(PlayerUi.Empty)
    val state: StateFlow<PlayerUi> = _state

    /** Shows a message (set by the UI shell: the snackbar). */
    var onError: ((String) -> Unit)? = null

    suspend fun refresh() {
        val (ui, error) = withContext(Dispatchers.IO) {
            runCatching { PlayerUi(core.nowPlaying(), core.queue(), core.controlling()) }.getOrNull() to
                runCatching { core.takeRemoteError() }.getOrNull()
        }
        if (ui != null) _state.value = ui
        // A command the controlled device refused (e.g. nothing playable there).
        error?.let { onError?.invoke(it) }
    }
}

/** Network reachability, for the offline banner. */
class Connectivity(context: Context) {
    private val _online = MutableStateFlow(true)
    val online: StateFlow<Boolean> = _online

    init {
        val cm = context.getSystemService(ConnectivityManager::class.java)
        _online.value = cm.activeNetwork?.let { cm.getNetworkCapabilities(it) }
            ?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true
        val request = NetworkRequest.Builder().addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET).build()
        cm.registerNetworkCallback(
            request,
            object : ConnectivityManager.NetworkCallback() {
                private val up = mutableSetOf<Network>()
                override fun onAvailable(network: Network) {
                    synchronized(up) { up.add(network); _online.value = true }
                }
                override fun onLost(network: Network) {
                    synchronized(up) { up.remove(network); _online.value = up.isNotEmpty() }
                }
            },
        )
    }
}

/**
 * Runs core calls off the main thread and reports failures as one line for
 * the snackbar. Commands refresh the player state at once.
 */
class Actions(
    private val core: Core,
    private val scope: CoroutineScope,
    private val player: PlayerModel,
    private val report: (String) -> Unit,
) {
    fun run(failure: String, block: suspend Core.() -> Unit) {
        scope.launch {
            val r = withContext(Dispatchers.IO) { runCatching { core.block() } }
            r.onFailure { report("$failure: ${it.userMessage()}") }
            player.refresh()
        }
    }

    fun <T> fetch(failure: String, block: suspend Core.() -> T, failed: () -> Unit = {}, then: (T) -> Unit) {
        scope.launch {
            withContext(Dispatchers.IO) { runCatching { core.block() } }
                .onSuccess(then)
                .onFailure { report("$failure: ${it.userMessage()}"); failed() }
            player.refresh()
        }
    }

    fun say(message: String) = report(message)
}

/** The text to show for a failure: the core's reason, not the binding's field dump. */
fun Throwable.userMessage(): String = when (this) {
    is uniffi.tonearm_ffi.CoreException.Failed -> reason
    is uniffi.tonearm_ffi.CoreException.Auth -> reason
    is uniffi.tonearm_ffi.CoreException.Unreachable -> reason
    else -> message ?: toString()
}

