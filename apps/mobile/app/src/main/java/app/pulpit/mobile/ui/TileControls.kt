package app.pulpit.mobile.ui

import androidx.compose.runtime.*
import kotlin.math.abs

@Immutable data class SeriesWindow(val points: List<Double>)
@Immutable data class TileItems(val values: List<String>)
@Immutable data class StatusCompact(val provider: String, val count: Int, val state: String = "working")
@Immutable data class StatusProgress(val positionMs: Long, val durationMs: Long, val playing: Boolean)
@Immutable data class StatusRow(
    val label: String = "", val value: String = "", val state: String = "off",
    val percent: Double? = null, val provider: String = "", val isHeader: Boolean = false,
)
@Immutable data class StatusData(
    val rows: List<StatusRow>, val compact: List<StatusCompact> = emptyList(), val summary: String = "",
    val rowStyle: String = "name", val image: String? = null, val progress: StatusProgress? = null, val provider: String? = null,
)

const val SWIPE_MIN_PX = 64f
enum class Swipe { None, Left, Right }
val Swipe.isRecognized get() = this != Swipe.None

fun classifySwipe(dx: Float, dy: Float, minPx: Float): Swipe =
    if (abs(dx) < minPx || abs(dx) <= abs(dy)) Swipe.None else if (dx < 0) Swipe.Left else Swipe.Right

class GestureTracker {
    var longPressed = false; var doubleTapped = false; var moved = false
    val consumed get() = longPressed || doubleTapped || moved
    fun reset() { longPressed = false; doubleTapped = false; moved = false }
}

enum class ReleaseDecision { Fire, Cancel }

fun releaseDecision(
    consumed: Boolean, released: Boolean, declaresPressEnd: Boolean, declaresPressPair: Boolean, tapSentFromOnTap: Boolean = false,
): ReleaseDecision = when {
    tapSentFromOnTap -> ReleaseDecision.Cancel
    consumed && !declaresPressPair -> ReleaseDecision.Cancel
    released || declaresPressEnd -> ReleaseDecision.Fire
    else -> ReleaseDecision.Cancel
}

const val SLIDE_THROTTLE_MS = 120L

class SlideThrottle(private val throttleMs: Long = SLIDE_THROTTLE_MS) {
    private var lastSentAt = 0L
    fun push(value: Float, force: Boolean = false, send: (Float) -> Unit) {
        val now = System.currentTimeMillis()
        if (force || now - lastSentAt >= throttleMs) { lastSentAt = now; send(value) }
    }
}

class SliderStepLimiter(
    val step: Float = DEFAULT_STEP, val rateLimitMs: Long = DEFAULT_RATE_LIMIT_MS,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    companion object { const val DEFAULT_STEP = 0.05f; const val DEFAULT_RATE_LIMIT_MS = 50L }
    private var lastStepIndex: Int? = null
    private var lastTickTimeMs = 0L

    fun reset(initialValue: Float? = null) { lastStepIndex = initialValue?.let(::stepIndex); lastTickTimeMs = 0L }
    fun stepIndex(value: Float) = (value.coerceIn(0f, 1f) / step).toInt()

    fun onMove(value: Float): Boolean {
        val idx = stepIndex(value)
        val prev = lastStepIndex ?: run { lastStepIndex = idx; return false }
        if (idx != prev) {
            val now = clock()
            if (now - lastTickTimeMs >= rateLimitMs) { lastTickTimeMs = now; lastStepIndex = idx; return true }
        }
        return false
    }
}

class SlideDragController(
    private val throttle: SlideThrottle = SlideThrottle(), val stepLimiter: SliderStepLimiter = SliderStepLimiter(),
) {
    var dragValue: Float? by mutableStateOf(null)
        private set
    private var dragging by mutableStateOf(false)
    private var liveAtRelease: Double? by mutableStateOf(null)

    fun current(live: Double?): Float {
        val held = dragValue
        return if (held != null && (dragging || live == liveAtRelease)) held else live?.coerceIn(0.0, 1.0)?.toFloat() ?: held ?: 0.5f
    }

    fun onLive(live: Double?) { if (!dragging && dragValue != null && live != liveAtRelease) dragValue = null }
    fun start(v: Float, send: (Float) -> Unit) { dragging = true; dragValue = v; stepLimiter.reset(v); throttle.push(v, true, send) }
    fun move(v: Float, onStepTick: () -> Unit = {}, send: (Float) -> Unit) { dragValue = v; if (stepLimiter.onMove(v)) onStepTick(); throttle.push(v, send = send) }
    fun move(v: Float, send: (Float) -> Unit) = move(v, {}, send)
    fun end(live: Double?, send: (Float) -> Unit) { throttle.push(current(live), true, send); dragging = false; liveAtRelease = live }
    fun cancel(live: Double?, send: (Float) -> Unit) { end(live, send); dragValue = null }
    fun snap(v: Float, live: Double?) { dragValue = v; liveAtRelease = live }
}
