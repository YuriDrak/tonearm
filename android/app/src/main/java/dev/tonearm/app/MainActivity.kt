package dev.tonearm.app

import android.Manifest
import android.content.ComponentName
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import dev.tonearm.app.ui.TonearmRoot
import uniffi.tonearm_ffi.Core

class MainActivity : ComponentActivity() {
    private var controller: MediaController? = null

    private val askStartup = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
        if (PhoneMusic.imagePermission?.let { result[it] } == true) coversAllowed(application.tonearm.core)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        // The playback notification needs this on Android 13+; the system
        // dialog explains it. Phone music added before covers needed their own
        // permission asks for that one too.
        val missing = buildList {
            if (Build.VERSION.SDK_INT >= 33 &&
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            ) add(Manifest.permission.POST_NOTIFICATIONS)
            if (PhoneMusic.granted(this@MainActivity) && !PhoneMusic.imagesGranted(this@MainActivity)) {
                PhoneMusic.imagePermission?.let { add(it) }
            }
        }
        if (missing.isNotEmpty() && savedInstanceState == null) askStartup.launch(missing.toTypedArray())
        val app = application.tonearm
        setContent { TonearmRoot(app) }
    }

    @androidx.annotation.OptIn(markerClass = [androidx.media3.common.util.UnstableApi::class])
    override fun onStart() {
        super.onStart()
        // Connecting a controller starts the playback service and its session.
        val token = SessionToken(this, ComponentName(this, PlaybackService::class.java))
        val future = MediaController.Builder(this, token).buildAsync()
        future.addListener({ controller = runCatching { future.get() }.getOrNull() }, androidx.core.content.ContextCompat.getMainExecutor(this))
    }

    override fun onStop() {
        controller?.release()
        controller = null
        super.onStop()
    }
}

/** Covers stored as image files became readable: look again for missing ones. */
fun coversAllowed(core: Core) {
    Thread {
        core.retryMissingArt()
        android.os.Handler(android.os.Looper.getMainLooper()).post { ArtCache.retryMissing() }
    }.start()
}
