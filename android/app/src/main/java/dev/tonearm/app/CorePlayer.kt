package dev.tonearm.app

import android.os.Handler
import android.os.Looper
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.common.util.UnstableApi
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import uniffi.tonearm_ffi.Command
import uniffi.tonearm_ffi.Core
import uniffi.tonearm_ffi.CoreListener
import uniffi.tonearm_ffi.RepeatMode

/**
 * A Media3 player that does not decode anything: its state comes from the
 * Rust player and its commands go back to it. This gives the app Media3's
 * session, notification, lock screen, Bluetooth and headset controls.
 *
 * It always represents **this phone's own player** (`local*` calls), never a
 * device the app is remote-controlling: the queue belongs to the device that
 * plays it, so headset buttons, the lock screen and the notification act on
 * the phone's playback. Remote control happens in the app's UI, which shows
 * which device it controls.
 */
@UnstableApi
class CorePlayer(private val core: Core, looper: Looper) : SimpleBasePlayer(looper) {
    private val handler = Handler(looper)
    private val artWorker = java.util.concurrent.Executors.newSingleThreadExecutor()
    @Volatile private var artFor: String? = null
    @Volatile private var artUri: android.net.Uri? = null

    /** Fetches the current cover off the main thread when the track changes. */
    private fun refreshArt(currentUid: String?) {
        if (currentUid == artFor) return
        artFor = currentUid
        artWorker.execute {
            val path = runCatching { core.localArt(600u) }.getOrNull()
            val uri = path?.let { android.net.Uri.fromFile(java.io.File(it)) }
            if (uri != artUri) {
                artUri = uri
                handler.post { invalidateState() }
            }
        }
    }

    /** Audio focus and becoming-noisy; set by the service. */
    var focus: AudioFocus? = null

    private var lastLogged: String? = null

    private fun changed() {
        val np = runCatching { core.localNowPlaying() }.getOrNull()
        val playing = np?.playing ?: false
        val desc = when {
            np == null -> "unavailable"
            !np.hasItem -> "idle"
            np.buffering -> "buffering"
            playing -> "playing"
            else -> "paused"
        }
        if (desc != lastLogged) {
            PbLog.i("core", "now $desc at ${np?.positionMs ?: 0} ms")
            lastLogged = desc
        }
        focus?.update(playing)
        invalidateState()
    }

    init {
        core.setListener(object : CoreListener {
            override fun onPlayerChanged() {
                handler.post { changed() }
            }
        })
    }

    private val commands = Player.Commands.Builder()
        .addAll(
            COMMAND_PLAY_PAUSE,
            COMMAND_STOP,
            COMMAND_SEEK_TO_NEXT,
            COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
            COMMAND_SEEK_TO_PREVIOUS,
            COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
            COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM,
            COMMAND_SEEK_TO_MEDIA_ITEM,
            COMMAND_SET_SHUFFLE_MODE,
            COMMAND_SET_REPEAT_MODE,
            COMMAND_GET_CURRENT_MEDIA_ITEM,
            COMMAND_GET_TIMELINE,
            COMMAND_GET_METADATA,
        )
        .build()

    override fun getState(): State {
        val np = core.localNowPlaying()
        val queue = core.localQueue()
        refreshArt(queue.firstOrNull { it.current }?.uid)
        val playlist = queue.map { q ->
            val meta = MediaMetadata.Builder().setTitle(q.title).setArtist(q.artist)
                .apply { if (q.current) setArtworkUri(artUri) }
                .build()
            MediaItemData.Builder(q.uid)
                .setMediaItem(MediaItem.Builder().setMediaId(q.uid).setMediaMetadata(meta).build())
                .setDurationUs(if (q.durationMs > 0uL) q.durationMs.toLong() * 1000 else C.TIME_UNSET)
                .build()
        }
        val builder = State.Builder()
            .setAvailableCommands(commands)
            .setPlaylist(playlist)
            .setPlayWhenReady(np.playing, PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            .setPlaybackState(
                when {
                    !np.hasItem || playlist.isEmpty() -> STATE_IDLE
                    np.buffering -> STATE_BUFFERING
                    else -> STATE_READY
                }
            )
            .setShuffleModeEnabled(np.shuffle)
            .setRepeatMode(
                when (np.repeat) {
                    RepeatMode.OFF -> REPEAT_MODE_OFF
                    RepeatMode.ALL -> REPEAT_MODE_ALL
                    RepeatMode.ONE -> REPEAT_MODE_ONE
                }
            )
        val index = np.index
        if (index != null && index.toInt() < playlist.size) {
            builder.setCurrentMediaItemIndex(index.toInt())
            builder.setContentPositionMs(
                PositionSupplier.getExtrapolating(np.positionMs.toLong(), if (np.playing && !np.buffering) 1f else 0f)
            )
        }
        return builder.build()
    }

    private fun run(c: Command): ListenableFuture<*> {
        // From the media session: notification, lock screen, headset,
        // Bluetooth, Android Auto, other apps' controllers.
        PbLog.i("session", PbLog.describe(c))
        runCatching { core.localCommand(c) }.onFailure { PbLog.i("session", "${PbLog.describe(c)} failed: ${it.message}") }
        return Futures.immediateVoidFuture()
    }

    override fun handleSetPlayWhenReady(playWhenReady: Boolean): ListenableFuture<*> =
        run(if (playWhenReady) Command.Play else Command.Pause)

    override fun handleStop(): ListenableFuture<*> = run(Command.Stop)

    override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> =
        when (seekCommand) {
            COMMAND_SEEK_TO_NEXT, COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> run(Command.Next)
            COMMAND_SEEK_TO_PREVIOUS, COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> run(Command.Previous)
            COMMAND_SEEK_TO_MEDIA_ITEM ->
                run(Command.Start(mediaItemIndex.toUInt(), positionMs.coerceAtLeast(0).toULong()))
            else -> run(Command.Seek(positionMs.coerceAtLeast(0).toULong()))
        }

    override fun handleSetShuffleModeEnabled(shuffleModeEnabled: Boolean): ListenableFuture<*> =
        run(Command.SetShuffle(shuffleModeEnabled))

    override fun handleSetRepeatMode(repeatMode: Int): ListenableFuture<*> =
        run(
            Command.SetRepeat(
                when (repeatMode) {
                    REPEAT_MODE_ONE -> RepeatMode.ONE
                    REPEAT_MODE_ALL -> RepeatMode.ALL
                    else -> RepeatMode.OFF
                }
            )
        )
}
