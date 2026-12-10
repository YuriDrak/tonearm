package dev.tonearm.app

import android.app.Application
import uniffi.tonearm_ffi.Core

/** Owns the single Rust core of the process. */
class TonearmApp : Application() {
    val core: Core by lazy { Core(filesDir.absolutePath) }

    override fun onCreate() {
        super.onCreate()
        NativeBridge.initContext(this)
    }
}

val Application.tonearm: TonearmApp get() = this as TonearmApp
