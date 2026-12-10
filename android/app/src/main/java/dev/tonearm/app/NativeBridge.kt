package dev.tonearm.app

import android.content.Context

/** JNI glue that UniFFI does not cover: the audio backend needs the app context. */
object NativeBridge {
    init {
        System.loadLibrary("tonearm_ffi")
    }

    @JvmStatic
    external fun initContext(context: Context)
}
