package dev.tonearm.app

import android.app.Application
import android.net.wifi.WifiManager
import android.os.Build
import android.provider.Settings
import android.util.Log
import uniffi.tonearm_ffi.Core
import kotlin.concurrent.thread

/** Owns the single Rust core of the process. */
class TonearmApp : Application() {
    val core: Core by lazy { Core(filesDir.absolutePath) }
    private var multicast: WifiManager.MulticastLock? = null

    override fun onCreate() {
        super.onCreate()
        NativeBridge.initContext(this)
        // mDNS (finding other devices on the LAN) needs a multicast lock.
        val wifi = applicationContext.getSystemService(WIFI_SERVICE) as WifiManager
        multicast = wifi.createMulticastLock("tonearm-discovery").apply {
            setReferenceCounted(false)
            acquire()
        }
        // Remote control: other devices and the hub can reach this phone.
        thread(name = "tonearm-remote-start") {
            runCatching { core.startRemote(deviceName()) }
                .onFailure { Log.w("tonearm", "remote control unavailable", it) }
        }
    }

    fun deviceName(): String =
        Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME)
            ?.takeIf { it.isNotBlank() } ?: Build.MODEL
}

val Application.tonearm: TonearmApp get() = this as TonearmApp
