package dev.tonearm.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.Dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Decoded covers kept in memory (the core keeps the files on disk). */
object ArtCache {
    private val cache = object : LruCache<String, Bitmap>(24 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.byteCount
    }

    /** Bumped when missing covers should be looked up again. */
    var generation by mutableIntStateOf(0)
        private set

    fun retryMissing() {
        generation++
    }

    fun load(path: String?): Bitmap? {
        if (path == null) return null
        cache.get(path)?.let { return it }
        return BitmapFactory.decodeFile(path)?.also { cache.put(path, it) }
    }
}

/** A cover, or a placeholder; `path` is fetched off the main thread. */
@Composable
fun Cover(key: Any?, size: Dp, fetch: suspend () -> String?) {
    val bitmap by produceState<ImageBitmap?>(null, key, ArtCache.generation) {
        value = withContext(Dispatchers.IO) { ArtCache.load(runCatching { fetch() }.getOrNull())?.asImageBitmap() }
    }
    val shape = RoundedCornerShape(6)
    val b = bitmap
    if (b != null) {
        Image(b, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.size(size).clip(shape))
    } else {
        Box(Modifier.size(size).clip(shape).background(MaterialTheme.colorScheme.surfaceVariant))
    }
}
