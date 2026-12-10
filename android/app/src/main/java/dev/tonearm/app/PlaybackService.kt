package dev.tonearm.app

import androidx.media3.common.util.UnstableApi
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService

/** Keeps playback alive in the background and publishes the media session. */
@UnstableApi
class PlaybackService : MediaSessionService() {
    private var session: MediaSession? = null
    private var focus: AudioFocus? = null

    override fun onCreate() {
        super.onCreate()
        val core = application.tonearm.core
        val player = CorePlayer(core, mainLooper)
        focus = AudioFocus(this, core, android.os.Handler(mainLooper)).also { player.focus = it }
        session = MediaSession.Builder(this, player).build()
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo): MediaSession? = session

    override fun onDestroy() {
        focus?.release()
        focus = null
        session?.run {
            player.release()
            release()
        }
        session = null
        super.onDestroy()
    }
}
