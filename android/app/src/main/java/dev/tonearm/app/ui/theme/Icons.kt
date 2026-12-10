package dev.tonearm.app.ui.theme

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/**
 * Tonearm's icon set: 2 dp round-capped strokes on a 24 dp grid, with solid
 * transport glyphs. One family everywhere (docs/android-ui.md §8).
 */
object TIcons {
    private fun circle(cx: Float, cy: Float, r: Float) =
        "M${cx - r} $cy a$r $r 0 1 0 ${2 * r} 0 a$r $r 0 1 0 ${-2 * r} 0"

    private fun rect(x: Float, y: Float, w: Float, h: Float, r: Float) =
        "M${x + r} $y H${x + w - r} a$r $r 0 0 1 $r $r V${y + h - r} a$r $r 0 0 1 ${-r} $r " +
            "H${x + r} a$r $r 0 0 1 ${-r} ${-r} V${y + r} a$r $r 0 0 1 $r ${-r} Z"

    private fun icon(
        name: String,
        stroke: List<String> = emptyList(),
        fill: List<String> = emptyList(),
        mirror: Boolean = false,
    ): ImageVector {
        val b = ImageVector.Builder(
            name = name, defaultWidth = 24.dp, defaultHeight = 24.dp,
            viewportWidth = 24f, viewportHeight = 24f, autoMirror = mirror,
        )
        for (d in fill) b.addPath(pathData = addPathNodes(d), fill = SolidColor(Color.Black))
        for (d in stroke) {
            b.addPath(
                pathData = addPathNodes(d),
                stroke = SolidColor(Color.Black),
                strokeLineWidth = 2f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
        }
        return b.build()
    }

    // ---- navigation -------------------------------------------------------
    val Home = icon("home", stroke = listOf("M4 10.5 L12 4 L20 10.5 V18.5 a1.5 1.5 0 0 1 -1.5 1.5 H15 V14.5 H9 V20 H5.5 a1.5 1.5 0 0 1 -1.5 -1.5 Z"))
    val Library = icon("library", stroke = listOf("M5 4 V20", "M9.5 4 V20", "M13.8 5.2 L18.6 19.4"))
    val Search = icon("search", stroke = listOf(circle(10.5f, 10.5f, 6.5f), "M15.5 15.5 L20 20"))
    val Settings = icon(
        "settings",
        stroke = listOf(
            circle(12f, 12f, 3f), circle(12f, 12f, 7f),
            "M12 2.5 V5", "M12 19 V21.5", "M2.5 12 H5", "M19 12 H21.5",
            "M5.3 5.3 L7 7", "M17 17 L18.7 18.7", "M5.3 18.7 L7 17", "M17 7 L18.7 5.3",
        ),
    )
    val Back = icon("back", stroke = listOf("M15 5 L8 12 L15 19", "M8.5 12 H20"), mirror = true)
    val ChevronRight = icon("chevron", stroke = listOf("M9 6 L15 12 L9 18"), mirror = true)
    val ExpandDown = icon("expand", stroke = listOf("M6 9 L12 15 L18 9"))
    val Close = icon("close", stroke = listOf("M6 6 L18 18", "M18 6 L6 18"))
    val More = icon("more", fill = listOf(circle(12f, 5f, 1.7f), circle(12f, 12f, 1.7f), circle(12f, 19f, 1.7f)))

    // ---- transport (solid) ------------------------------------------------
    val Play = icon("play", fill = listOf("M8 4.8 Q8 3.9 8.8 4.4 L19 11.1 Q19.8 11.6 19 12.2 L8.8 19.6 Q8 20.1 8 19.2 Z"))
    val Pause = icon("pause", fill = listOf(rect(6f, 4.5f, 4.5f, 15f, 1.2f), rect(13.5f, 4.5f, 4.5f, 15f, 1.2f)))
    val Next = icon(
        "next",
        fill = listOf("M5 6.2 Q5 5.3 5.8 5.8 L14.5 11.4 Q15.2 12 14.5 12.6 L5.8 18.2 Q5 18.7 5 17.8 Z"),
        stroke = listOf("M18.5 6 V18"),
    )
    val Previous = icon(
        "previous",
        fill = listOf("M19 6.2 Q19 5.3 18.2 5.8 L9.5 11.4 Q8.8 12 9.5 12.6 L18.2 18.2 Q19 18.7 19 17.8 Z"),
        stroke = listOf("M5.5 6 V18"),
    )
    val Shuffle = icon(
        "shuffle",
        stroke = listOf(
            "M4 17 H7 C11 17 13 7 17 7 H20", "M17.5 4.5 L20 7 L17.5 9.5",
            "M4 7 H7 C8.6 7 9.7 8.4 10.6 10", "M13.4 14 C14.3 15.6 15.4 17 17 17 H20", "M17.5 14.5 L20 17 L17.5 19.5",
        ),
    )
    val Repeat = icon(
        "repeat",
        stroke = listOf(
            "M17 4.5 L19.5 7 L17 9.5", "M4.5 11.5 V10 a3 3 0 0 1 3 -3 H19.5",
            "M7 19.5 L4.5 17 L7 14.5", "M19.5 12.5 V14 a3 3 0 0 1 -3 3 H4.5",
        ),
    )
    val RepeatOne = icon(
        "repeat_one",
        stroke = listOf(
            "M17 4.5 L19.5 7 L17 9.5", "M4.5 11.5 V10 a3 3 0 0 1 3 -3 H19.5",
            "M7 19.5 L4.5 17 L7 14.5", "M19.5 12.5 V14 a3 3 0 0 1 -3 3 H4.5", "M11.2 10.8 L12.4 10.2 V13.8",
        ),
    )

    // ---- player -----------------------------------------------------------
    val Queue = icon("queue", stroke = listOf("M4 6 H17", "M4 11 H17", "M4 16 H11"), fill = listOf("M14.5 13.6 Q14.5 13 15 13.3 L19.6 16.3 Q20.1 16.7 19.6 17 L15 20 Q14.5 20.3 14.5 19.7 Z"))
    val Timer = icon("sleep", stroke = listOf("M19.5 14.6 A8 8 0 1 1 9.4 4.5 A6.2 6.2 0 0 0 19.5 14.6 Z"))
    val Tune = icon(
        "tune",
        stroke = listOf("M4 7 H20", "M4 12 H20", "M4 17 H20"),
        fill = listOf(circle(9f, 7f, 2.6f), circle(15.5f, 12f, 2.6f), circle(7.5f, 17f, 2.6f)),
    )
    val Speaker = icon("speaker", stroke = listOf("M4 9.5 H7.5 L12 5.5 V18.5 L7.5 14.5 H4 Z", "M15.5 9.2 a4 4 0 0 1 0 5.6", "M18 6.6 a7.6 7.6 0 0 1 0 10.8"))
    val Headphones = icon(
        "headphones",
        stroke = listOf("M4 16 V13 a8 8 0 0 1 16 0 V16", "M4 14 H7 V20 H5.5 a1.5 1.5 0 0 1 -1.5 -1.5 Z", "M20 14 H17 V20 H18.5 a1.5 1.5 0 0 0 1.5 -1.5 Z"),
    )
    val Bluetooth = icon("bluetooth", stroke = listOf("M7 7.5 L17 16.5 L12 21 V3 L17 7.5 L7 16.5"))
    val Usb = icon("usb", stroke = listOf("M12 3 V17", "M9.5 5.5 L12 3 L14.5 5.5", "M12 14 L7.5 11 V9", "M12 12 L16.5 9.5 V8", circle(12f, 19f, 2f)))
    val Speed = icon("speed", stroke = listOf("M4.5 17 a8 8 0 1 1 15 0", "M12 14 L16 9"))

    // ---- content ----------------------------------------------------------
    val Album = icon("album", stroke = listOf(circle(12f, 12f, 8.5f), circle(12f, 12f, 2.5f)))
    val Artist = icon("artist", stroke = listOf(circle(12f, 8.5f, 3.5f), "M5 20 a7 7 0 0 1 14 0"))
    val Note = icon("note", stroke = listOf("M9 17.5 V5.5 L19 4 V15.5", circle(6.8f, 17.5f, 2.2f), circle(16.8f, 15.5f, 2.2f)))
    val Playlist = icon("playlist", stroke = listOf("M4 6 H15", "M4 11 H15", "M4 16 H10", "M18.5 8 V16.5", circle(16.3f, 16.5f, 2.2f)))
    val Genre = icon(
        "genre",
        stroke = listOf("M4 12.4 V5.5 a1.5 1.5 0 0 1 1.5 -1.5 H12.4 L20 11.6 L11.6 20 Z"),
        fill = listOf(circle(8.2f, 8.2f, 1.3f)),
    )

    // ---- lists and actions ------------------------------------------------
    val Add = icon("add", stroke = listOf("M12 5 V19", "M5 12 H19"))
    val Drag = icon("drag", stroke = listOf("M5 9 H19", "M5 15 H19"))
    val Delete = icon("delete", stroke = listOf("M5 7 H19", "M10 4 H14", "M7 7 L8 19.5 H16 L17 7"))
    val Check = icon("check", stroke = listOf("M5 12.5 L10 17.5 L19 7"))
    val Grid = icon("grid", stroke = listOf(rect(4f, 4f, 7f, 7f, 1.5f), rect(13f, 4f, 7f, 7f, 1.5f), rect(4f, 13f, 7f, 7f, 1.5f), rect(13f, 13f, 7f, 7f, 1.5f)))
    val List = icon("list", stroke = listOf("M4 6 H20", "M4 12 H20", "M4 18 H20"))
    val Sort = icon("sort", stroke = listOf("M7 5 V19", "M4 16 L7 19 L10 16", "M13.5 7 H20", "M13.5 12 H18", "M13.5 17 H16"))
    val Refresh = icon("refresh", stroke = listOf("M19 12 a7 7 0 1 1 -2.05 -4.95", "M19 4.5 V8 H15.5"))
    val Import = icon("import", stroke = listOf("M12 4 V14", "M8 10 L12 14 L16 10", "M5 16 V18.5 a1.5 1.5 0 0 0 1.5 1.5 H17.5 a1.5 1.5 0 0 0 1.5 -1.5 V16"))
    val Power = icon("bypass", stroke = listOf("M12 4 V11.5", "M7.6 6.8 a7 7 0 1 0 8.8 0"))

    // ---- states and sources -----------------------------------------------
    val CloudOff = icon(
        "offline",
        stroke = listOf("M7 18 H17 a3.5 3.5 0 0 0 0.6 -6.95 A5.5 5.5 0 0 0 7.1 10.2 A4 4 0 0 0 7 18 Z", "M4 4 L20 20"),
    )
    val Warning = icon("warning", stroke = listOf("M12 4 L21 19.5 H3 Z", "M12 10 V14"), fill = listOf(circle(12f, 17f, 1.1f)))
    val Info = icon("info", stroke = listOf(circle(12f, 12f, 8.5f), "M12 11 V16"), fill = listOf(circle(12f, 8f, 1.1f)))
    val Server = icon(
        "server",
        stroke = listOf(rect(4f, 4f, 16f, 7f, 1.8f), rect(4f, 13f, 16f, 7f, 1.8f)),
        fill = listOf(circle(7.5f, 7.5f, 1f), circle(7.5f, 16.5f, 1f)),
    )
    val Phone = icon("phone", stroke = listOf(rect(7f, 3f, 10f, 18f, 2f), "M11 18 H13"))
    val Devices = icon(
        "devices",
        stroke = listOf("M14 17 H4.5 a1.5 1.5 0 0 1 -1.5 -1.5 V6.5 a1.5 1.5 0 0 1 1.5 -1.5 H16.5 a1.5 1.5 0 0 1 1.5 1.5 V8", rect(15.5f, 10f, 5.5f, 10f, 1.5f)),
    )
    val Folder = icon("folder", stroke = listOf("M3.5 7 a1.5 1.5 0 0 1 1.5 -1.5 H9.5 L11.5 7.5 H19 a1.5 1.5 0 0 1 1.5 1.5 V17.5 a1.5 1.5 0 0 1 -1.5 1.5 H5 a1.5 1.5 0 0 1 -1.5 -1.5 Z"))
}
