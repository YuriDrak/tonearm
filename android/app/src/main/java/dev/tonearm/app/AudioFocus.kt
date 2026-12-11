package dev.tonearm.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Handler
import android.util.Log
import uniffi.tonearm_ffi.Command
import uniffi.tonearm_ffi.Core

/**
 * Audio focus and "becoming noisy" for the Rust player (P2.6). Media3 does
 * this only for ExoPlayer; our player is the core, so the service does it:
 *
 * - playing starts → request focus; refused → pause;
 * - permanent loss (another music app) → pause, no resume;
 * - transient loss (a call, navigation prompt) → pause, resume on regain;
 * - "may duck" → volume × 0.2, restored on regain;
 * - headphones unplugged / Bluetooth gone → pause.
 *
 * [update] is called on the main thread whenever the player changes.
 */
class AudioFocus(private val context: Context, private val core: Core, private val handler: Handler) {
    private val am = context.getSystemService(AudioManager::class.java)
    private var held = false
    private var resumeOnGain = false
    private var duckedFrom: Double? = null
    private var noisyRegistered = false
    /** The next "not playing" update is our own pause (focus loss), not the user's. */
    private var pausingForFocus = false
    private var wasPlaying = false

    private val listener = AudioManager.OnAudioFocusChangeListener { change ->
        PbLog.i("focus", "change ${focusName(change)} (held=$held resumeOnGain=$resumeOnGain)")
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> {
                duckedFrom?.let { send(Command.SetVolume(it)) }
                duckedFrom = null
                if (resumeOnGain) send(Command.Play)
                resumeOnGain = false
            }
            AudioManager.AUDIOFOCUS_LOSS -> {
                held = false
                resumeOnGain = false
                send(Command.Pause)
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
                resumeOnGain = isPlaying()
                if (resumeOnGain) {
                    pausingForFocus = true
                    send(Command.Pause)
                }
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                val v = runCatching { core.localNowPlaying().volume }.getOrDefault(1.0)
                if (duckedFrom == null) duckedFrom = v
                send(Command.SetVolume(v * 0.2))
            }
        }
    }

    private val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(
            AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                .build(),
        )
        .setWillPauseWhenDucked(false)
        .setOnAudioFocusChangeListener(listener, handler)
        .build()

    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(c: Context, intent: Intent) {
            if (intent.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) {
                PbLog.i("noisy", "audio becoming noisy: pause")
                resumeOnGain = false
                send(Command.Pause)
            }
        }
    }

    private fun isPlaying() = runCatching { core.localNowPlaying().playing }.getOrDefault(false)

    private fun send(c: Command) {
        PbLog.i("focus", "send ${PbLog.describe(c)}")
        runCatching { core.localCommand(c) }.onFailure { Log.w("tonearm", "audio focus: $c failed", it) }
    }

    /** Follows this phone's own player: takes focus when its playback starts. */
    fun update(playing: Boolean) {
        val stopped = wasPlaying && !playing
        wasPlaying = playing
        if (playing) {
            pausingForFocus = false
            if (!held) {
                val r = am.requestAudioFocus(request)
                held = r == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
                PbLog.i("focus", "request -> ${if (held) "granted" else "refused ($r)"}")
                if (!held) {
                    // A call is active, or (Android 15+) the app is neither in
                    // front nor a foreground service.
                    send(Command.Pause)
                    return
                }
            }
            if (!noisyRegistered) {
                val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
                if (android.os.Build.VERSION.SDK_INT >= 33) {
                    context.registerReceiver(noisy, filter, Context.RECEIVER_NOT_EXPORTED)
                } else {
                    context.registerReceiver(noisy, filter)
                }
                noisyRegistered = true
            }
        } else {
            // A pause that was not ours (the user's, the sleep timer's) ends
            // the wait for focus: do not start again when it comes back.
            if (stopped) {
                if (!pausingForFocus) resumeOnGain = false
                pausingForFocus = false
            }
            if (noisyRegistered) {
                runCatching { context.unregisterReceiver(noisy) }
                noisyRegistered = false
            }
            // Keep focus during a transient pause so it can come back.
            if (held && !resumeOnGain) {
                am.abandonAudioFocusRequest(request)
                held = false
                PbLog.i("focus", "abandoned")
            }
        }
    }

    fun release() {
        update(playing = false)
        if (held) am.abandonAudioFocusRequest(request)
        held = false
    }
}

private fun focusName(change: Int) = when (change) {
    AudioManager.AUDIOFOCUS_GAIN -> "GAIN"
    AudioManager.AUDIOFOCUS_LOSS -> "LOSS"
    AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> "LOSS_TRANSIENT"
    AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> "LOSS_TRANSIENT_CAN_DUCK"
    else -> change.toString()
}
