package dev.tonearm.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Decoded covers kept in memory (the core keeps the files on disk). Covers
 * are decoded close to the size they are shown at, so a grid of 100 albums
 * does not hold 100 full-size bitmaps.
 */
object ArtCache {
    private val cache = object : LruCache<String, Bitmap>(32 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount
    }

    /** Bumped when missing covers should be looked up again. */
    var generation by mutableIntStateOf(0)
        private set

    fun retryMissing() {
        generation++
    }

    fun load(path: String?, px: Int): Bitmap? {
        if (path == null) return null
        val key = "$path@$px"
        cache.get(key)?.let { return it }
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(path, bounds)
        if (bounds.outWidth <= 0) return null
        var sample = 1
        while (bounds.outWidth / (sample * 2) >= px && bounds.outHeight / (sample * 2) >= px) sample *= 2
        val opts = BitmapFactory.Options().apply { inSampleSize = sample }
        return BitmapFactory.decodeFile(path, opts)?.also { cache.put(key, it) }
    }
}

/**
 * Cover loads run on at most four threads: a grid of hundreds of albums
 * must not open hundreds of downloads against a home server while music is
 * streaming from it (the core also gives playback priority on the network).
 */
@OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
private val ArtLoads = Dispatchers.IO.limitedParallelism(4)

/**
 * A cover bitmap for `key`, fetched and decoded off the main thread; null
 * while loading or when there is none. `fetch` returns the file path.
 */
@Composable
fun rememberArt(key: Any?, px: Int, fetch: suspend () -> String?): Bitmap? {
    val bitmap by produceState<Bitmap?>(null, key, px, ArtCache.generation) {
        value = if (key == null) {
            null
        } else {
            withContext(ArtLoads) { ArtCache.load(runCatching { fetch() }.getOrNull(), px) }
        }
    }
    return bitmap
}
