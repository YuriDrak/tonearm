package dev.tonearm.app.data

import dev.tonearm.app.PbLog
import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import dev.tonearm.app.ui.theme.Appearance
import dev.tonearm.app.ui.theme.ThemeMode
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.tonearm_ffi.Command
import uniffi.tonearm_ffi.Core

/** Android-side preferences (appearance, recent searches, library view). */
class Prefs(context: Context) {
    private val sp = context.getSharedPreferences("ui", Context.MODE_PRIVATE)

    private val _appearance = MutableStateFlow(
        Appearance(
            mode = runCatching { ThemeMode.valueOf(sp.getString("theme", "System")!!) }.getOrDefault(ThemeMode.System),
            dynamicColor = sp.getBoolean("dynamic", true),
        ),
    )
    val appearance: StateFlow<Appearance> = _appearance

    fun setAppearance(a: Appearance) {
        sp.edit().putString("theme", a.mode.name).putBoolean("dynamic", a.dynamicColor).apply()
        _appearance.value = a
    }

    private val _recent = MutableStateFlow(sp.getString("recent", "")!!.split('\n').filter { it.isNotBlank() })
    val recentSearches: StateFlow<List<String>> = _recent

    fun addRecentSearch(q: String) {
        val t = q.trim()
        if (t.length < 2) return
        val list = (listOf(t) + _recent.value.filter { !it.equals(t, ignoreCase = true) }).take(8)
        sp.edit().putString("recent", list.joinToString("\n")).apply()
        _recent.value = list
    }

    fun clearRecentSearches() {
        sp.edit().remove("recent").apply()
        _recent.value = emptyList()
    }

    var albumGrid: Boolean
        get() = sp.getBoolean("album_grid", true)
        set(v) = sp.edit().putBoolean("album_grid", v).apply()
}

/** The audio route music goes to, as the Sound screens and output chip show it. */
data class OutputRoute(val key: String, val label: String, val kind: Kind) {
    enum class Kind { Speaker, Wired, Bluetooth, Usb, Other }
}

/**
 * Watches audio devices and tells the core which output is active, so each
 * output keeps its own Sound profile (A16.1). Priority follows what Android
 * routes media to: Bluetooth, then USB, then wired, then the speaker.
 */
class OutputWatcher(context: Context, private val core: Core, private val scope: CoroutineScope) {
    private val am = context.getSystemService(AudioManager::class.java)
    private val _route = MutableStateFlow(OutputRoute("speaker", "Phone speaker", OutputRoute.Kind.Speaker))
    val route: StateFlow<OutputRoute> = _route

    private fun routeOf(d: AudioDeviceInfo): OutputRoute? {
        val name = d.productName?.toString()?.takeIf { it.isNotBlank() }
        return when (d.type) {
            AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLE_SPEAKER ->
                OutputRoute("bt:${address(d) ?: name ?: "bluetooth"}", name ?: "Bluetooth", OutputRoute.Kind.Bluetooth)
            AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_ACCESSORY ->
                OutputRoute("usb:${name ?: "usb"}", name ?: "USB audio", OutputRoute.Kind.Usb)
            AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_LINE_ANALOG ->
                OutputRoute("wired", "Wired headphones", OutputRoute.Kind.Wired)
            AudioDeviceInfo.TYPE_BUILTIN_SPEAKER ->
                OutputRoute("speaker", "Phone speaker", OutputRoute.Kind.Speaker)
            else -> null
        }
    }

    /** The device's MAC address (API 28+), so two headphones keep separate settings. */
    private fun address(d: AudioDeviceInfo): String? =
        if (android.os.Build.VERSION.SDK_INT >= 28) d.address.takeIf { it.isNotBlank() } else null

    private fun update() {
        val outs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS).mapNotNull(::routeOf)
        val pick = outs.firstOrNull { it.kind == OutputRoute.Kind.Bluetooth }
            ?: outs.firstOrNull { it.kind == OutputRoute.Kind.Usb }
            ?: outs.firstOrNull { it.kind == OutputRoute.Kind.Wired }
            ?: outs.firstOrNull() ?: return
        if (pick == _route.value && started) return
        started = true
        _route.value = pick
        scope.launch(Dispatchers.IO) {
            runCatching { core.setDspOutput(pick.key, pick.label) }
                .onFailure { Log.w("tonearm", "sound settings for ${pick.key} not applied", it) }
        }
    }

    private var started = false

    fun start() {
        am.registerAudioDeviceCallback(
            object : AudioDeviceCallback() {
                override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = update()
                override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = update()
            },
            Handler(Looper.getMainLooper()),
        )
        update()
    }
}

/**
 * Sleep timer: pauses after a duration or at the end of the current track.
 * The pause goes through the engine, which fades out first.
 */
class SleepTimer(private val core: Core, private val scope: CoroutineScope) {
    sealed interface Mode {
        data object Off : Mode
        data class At(val elapsedRealtime: Long) : Mode
        data object EndOfTrack : Mode
    }

    private val _mode = MutableStateFlow<Mode>(Mode.Off)
    val mode: StateFlow<Mode> = _mode
    private var job: Job? = null

    fun set(m: Mode) {
        job?.cancel()
        _mode.value = m
        if (m == Mode.Off) return
        job = scope.launch(Dispatchers.IO) {
            val startIndex = runCatching { core.nowPlaying().index }.getOrNull()
            while (isActive) {
                val due = when (m) {
                    is Mode.At -> SystemClock.elapsedRealtime() >= m.elapsedRealtime
                    Mode.EndOfTrack -> runCatching { core.nowPlaying() }.getOrNull()?.let { np ->
                        np.index != startIndex || !np.hasItem ||
                            (np.durationMs > 0uL && np.positionMs + 300uL >= np.durationMs)
                    } ?: false
                    Mode.Off -> false
                }
                if (due) {
                    PbLog.i("sleep-timer", "pause")
                    runCatching { core.command(Command.Pause) }
                    _mode.value = Mode.Off
                    return@launch
                }
                delay(if (m == Mode.EndOfTrack) 250 else 1000)
            }
        }
    }

    /** Minutes left (rounded up), or null when not counting down. */
    fun minutesLeft(): Long? = (mode.value as? Mode.At)?.let {
        ((it.elapsedRealtime - SystemClock.elapsedRealtime()).coerceAtLeast(0) + 59_999) / 60_000
    }
}
