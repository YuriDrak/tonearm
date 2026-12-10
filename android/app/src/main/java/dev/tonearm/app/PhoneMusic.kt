package dev.tonearm.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import java.io.File

/** Finds where music lives on the phone, through Android's media index. */
object PhoneMusic {
    val permission: String =
        if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_AUDIO else Manifest.permission.READ_EXTERNAL_STORAGE

    /** Cover images next to the music (`cover.jpg`); Android 13+ grants them separately. */
    val imagePermission: String? =
        if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES else null

    /** Everything asked for when adding the phone's music. */
    val permissions: Array<String> = listOfNotNull(permission, imagePermission).toTypedArray()

    fun granted(context: Context): Boolean =
        context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    fun imagesGranted(context: Context): Boolean =
        imagePermission == null || context.checkSelfPermission(imagePermission) == PackageManager.PERMISSION_GRANTED

    /**
     * Top-level folders (directly under shared storage, e.g. `Music`, `Download`)
     * that contain indexed audio. The core scans them recursively.
     */
    @Suppress("DEPRECATION") // DATA is still the absolute path of media files.
    fun folders(context: Context): List<String> {
        val root = Environment.getExternalStorageDirectory().absolutePath
        val found = sortedSetOf<String>()
        val projection = arrayOf(MediaStore.Audio.Media.DATA)
        context.contentResolver.query(
            MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, projection,
            // IS_AUDIOBOOK exists from Android 10; naming it earlier fails the query.
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                "${MediaStore.Audio.Media.IS_MUSIC} != 0 OR ${MediaStore.Audio.Media.IS_AUDIOBOOK} != 0"
            } else {
                "${MediaStore.Audio.Media.IS_MUSIC} != 0"
            },
            null, null,
        )?.use { c ->
            val col = c.getColumnIndexOrThrow(MediaStore.Audio.Media.DATA)
            while (c.moveToNext()) {
                val path = c.getString(col) ?: continue
                val rel = path.removePrefix("$root/")
                if (rel == path) continue // removable media: use its own root below
                val top = rel.substringBefore('/')
                if (top.isNotEmpty() && top != rel) found.add("$root/$top")
            }
        }
        if (found.isEmpty()) {
            listOf(Environment.DIRECTORY_MUSIC, Environment.DIRECTORY_DOWNLOADS)
                .map { File(root, it) }.filter { it.isDirectory }.forEach { found.add(it.absolutePath) }
        }
        return found.toList()
    }
}
