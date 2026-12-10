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

    private val listener = AudioManager.OnAudioFocusChangeListener { change ->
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
                send(Command.Pause)
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                val v = runCatching { core.nowPlaying().volume }.getOrDefault(1.0)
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
                resumeOnGain = false
                send(Command.Pause)
            }
        }
    }

    private fun isPlaying() = runCatching { core.nowPlaying().playing }.getOrDefault(false)

    private fun send(c: Command) {
        runCatching { core.command(c) }.onFailure { Log.w("tonearm", "audio focus: $c failed", it) }
    }

    /** Follows the player: takes focus when local playback starts. */
    fun update(playing: Boolean, local: Boolean) {
        if (playing && local) {
            if (!held) {
                held = am.requestAudioFocus(request) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
                if (!held) {
                    Log.i("tonearm", "audio focus refused; pausing")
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
            if (noisyRegistered) {
                runCatching { context.unregisterReceiver(noisy) }
                noisyRegistered = false
            }
            // Keep focus during a transient pause so it can come back.
            if (held && !resumeOnGain) {
                am.abandonAudioFocusRequest(request)
                held = false
            }
        }
    }

    fun release() {
        update(playing = false, local = false)
        if (held) am.abandonAudioFocusRequest(request)
        held = false
    }
}
