package app.pulpit.mobile.proto

import androidx.compose.runtime.Immutable
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*

val PULPIT_JSON: Json = Json { ignoreUnknownKeys = true; isLenient = true }

object V2 {
    const val PROTOCOL = 2; const val SERIES_CAP = 120
    const val TYPE_HELLO = "hello"; const val TYPE_WELCOME = "welcome"; const val TYPE_ERROR = "error"
    const val TYPE_BOARDS_SYNC = "boards.sync"; const val TYPE_BOARDS_DELTA = "boards.delta"
    const val TYPE_BOARD_OPEN = "board.open"; const val TYPE_STATE_SYNC = "state.sync"
    const val TYPE_STATE_PATCH = "state.patch"; const val TYPE_INTERACTION = "interaction"
    const val TYPE_SERVER_SHUTDOWN = "server.shutdown"

    const val KIND_BUTTON = "button"; const val KIND_TOGGLE = "toggle"; const val KIND_SLIDER = "slider"
    const val KIND_KNOB = "knob"; const val KIND_GRAPH = "graph"; const val KIND_LIST = "list"

    const val INT_TAP = "tap"; const val INT_PRESS_START = "press-start"; const val INT_PRESS_END = "press-end"
    const val INT_SLIDE = "slide"; const val INT_LONG_PRESS = "long-press"; const val INT_DOUBLE_TAP = "double-tap"
    const val INT_SWIPE_LEFT = "swipe-left"; const val INT_SWIPE_RIGHT = "swipe-right"

    const val SHAPE_SCALAR = "scalar"; const val SHAPE_SERIES = "series"
}

@Serializable
data class Frame(val v: Int, val id: String? = null, val ack: String? = null, @SerialName("type") val type: String, val payload: JsonElement? = null)

@Serializable
data class Hello(val client: String, val version: String, val name: String? = null, val capabilities: List<String> = emptyList())

@Serializable
data class Device(val id: String, val name: String)

@Serializable
data class ChannelInfo(val shape: String, val cap: Int? = null, val title: String? = null, val suffix: String? = null, val max: Double? = null)

@Serializable
data class Welcome(
    val protocol: Int,
    @SerialName("desktop_version") val desktopVersion: String,
    @SerialName("min_client") val minClient: String,
    val generation: Long,
    val device: Device,
    val token: String? = null,
    val channels: Map<String, ChannelInfo> = emptyMap(),
    val capabilities: List<String> = emptyList(),
)

@Serializable
data class ErrorPayload(val code: String, val message: String? = null)

@Immutable
@Serializable
data class Board(
    val id: Long, val name: String = "", val width: Int = 4, val height: Int = 3,
    val order: Int = 0, val background: Background? = null, val tiles: List<Tile> = emptyList(),
)

@Immutable
@Serializable
data class Background(val kind: String, val color: String? = null, val hash: String? = null) {
    companion object { fun color(value: String) = Background(kind = "color", color = value) }
}

internal fun JsonElement.contentOrNull(): String? =
    (this as? JsonPrimitive)?.let { runCatching { it.content }.getOrNull() }

@Immutable
@Serializable
data class Tile(
    val id: Long, val x: Int = 0, val y: Int = 0, val w: Int = 1, val h: Int = 1,
    val kind: String = V2.KIND_BUTTON, val params: JsonElement? = null,
    val state: StateRef? = null, @SerialName("text_state") val textState: StateRef? = null,
    val interactions: List<String> = emptyList(), val style: Style? = null,
    @SerialName("web_package") val webPackage: String? = null,
    @SerialName("asset_hash") val assetHash: String? = null,
    @SerialName("asset_hash2") val assetHash2: String? = null,
) {
    fun interacts(kind: String) = kind in interactions
    fun widgetHint() = param("widget")
    fun param(name: String) = (params as? JsonObject)?.get(name)?.contentOrNull()
    fun sliderDefault() = param("slider_default")?.toFloatOrNull()?.takeIf { it in 0f..1f }
}

@Immutable
@Serializable
data class StateRef(val channel: String, val shape: String = V2.SHAPE_SCALAR)

@Immutable
@Serializable
data class Style(
    val color: String? = null, val color2: String? = null,
    val icon: String? = null, val icon2: String? = null,
    @SerialName("icon_family") val iconFamily: String? = null,
    val title: String? = null, val shape: String? = null,
    @SerialName("border_color") val borderColor: String? = null,
    @SerialName("border_color2") val borderColor2: String? = null,
    @SerialName("icon_color") val iconColor: String? = null,
    @SerialName("icon_color2") val iconColor2: String? = null,
    @SerialName("title_color") val titleColor: String? = null,
    @SerialName("title_color2") val titleColor2: String? = null,
    @SerialName("title_position") val titlePosition: Int? = null,
    @SerialName("title_position2") val titlePosition2: Int? = null,
    @SerialName("title_box_color") val titleBoxColor: String? = null,
    @SerialName("title_box_color2") val titleBoxColor2: String? = null,
    @SerialName("shape2") val shape2: String? = null,
)

@Serializable
data class BoardsSync(val generation: Long, val boards: List<Board> = emptyList())

sealed class BoardOp {
    data class BoardSet(val board: Board) : BoardOp()
    data class BoardRemove(val boardId: Long) : BoardOp()
    data class TileSet(val boardId: Long, val tile: Tile) : BoardOp()
    data class TileRemove(val boardId: Long, val tileId: Long) : BoardOp()
    data class TileClear(val boardId: Long) : BoardOp()

    companion object {
        fun from(el: JsonElement, json: Json): BoardOp? {
            val obj = el as? JsonObject ?: return null
            val boardId = obj["board"]?.contentOrNull()?.toLongOrNull()
            return when (obj["op"]?.contentOrNull()) {
                "board-set" -> obj["board"]?.let { BoardSet(json.decodeFromString(Board.serializer(), it.toString())) }
                "board-remove" -> boardId?.let(::BoardRemove)
                "tile-set" -> boardId?.let { b -> obj["tile"]?.let { TileSet(b, json.decodeFromString(Tile.serializer(), it.toString())) } }
                "tile-remove" -> boardId?.let { b -> obj["tile"]?.contentOrNull()?.toLongOrNull()?.let { TileRemove(b, it) } }
                "tile-clear" -> boardId?.let(::TileClear)
                else -> null
            }
        }
    }
}

@Serializable
data class BoardsDelta(val generation: Long, val ops: List<JsonElement> = emptyList())

fun decodeDeltaOps(ops: List<JsonElement>, json: Json): List<BoardOp>? =
    try { ops.mapNotNull { BoardOp.from(it, json) } } catch (_: SerializationException) { null }

@Serializable data class BoardOpen(val board: Long)
@Serializable data class StateSync(val values: Map<String, JsonElement> = emptyMap(), val series: Map<String, List<Double>> = emptyMap())
@Serializable data class ChannelValue(val channel: String, val value: JsonElement)
@Serializable data class StatePatch(val changes: List<ChannelValue> = emptyList())
@Serializable data class InteractionArgs(val value: Double? = null, val delta: Double? = null, val dx: Double? = null, val dy: Double? = null)
@Serializable data class InteractionPayload(val board: Long, val tile: Long, val interaction: String, val args: InteractionArgs = InteractionArgs())
