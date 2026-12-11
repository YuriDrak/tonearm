package dev.tonearm.app

import android.os.SystemClock
import android.util.Log

/**
 * Playback transition log (tag `tonearm.pb`): who asked for what, and what
 * the player did. Every source of play/pause logs here (UI, media session,
 * audio focus, becoming noisy, sleep timer) and the Rust side logs the
 * matching `tonearm::transport` lines, so a "play snapped back" report
 * shows its cause:
 *
 * ```
 * adb logcat -s tonearm.pb tonearm
 * ```
 *
 * Rate-limited per key (identical lines within 250 ms are dropped), so a
 * stuck loop cannot flood the log.
 */
object PbLog {
    private const val TAG = "tonearm.pb"
    private val last = HashMap<String, Long>()

    /** UniFFI's object variants print as `Command$Toggle@1a2b`. */
    fun describe(c: Any): String = c.toString().let { if ('@' in it) c.javaClass.simpleName else it }

    @Synchronized
    fun i(source: String, msg: String) {
        val now = SystemClock.elapsedRealtime()
        val key = "$source|$msg"
        val prev = last[key]
        if (prev != null && now - prev < 250) return
        last[key] = now
        if (last.size > 64) last.entries.removeIf { now - it.value > 5_000 }
        Log.i(TAG, "[$source] $msg")
    }
}
