package app.pulpit.mobile.ui

import androidx.compose.animation.core.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.pulpit.mobile.R
import app.pulpit.mobile.proto.Tile
import kotlinx.coroutines.delay
import kotlinx.serialization.json.*
import java.text.SimpleDateFormat
import java.util.*
import kotlin.math.max

fun timerExtrapolateRemaining(
    durationMs: Long, elapsedMs: Long, startedAtMs: Long, running: Boolean, finished: Boolean, nowMs: Long,
): Long = if (finished) 0L else max(0L, durationMs - stopwatchExtrapolateElapsed(elapsedMs, startedAtMs, running, nowMs))

@Composable
fun rememberToolState(live: JsonElement?): JsonObject? {
    var last by remember { mutableStateOf<JsonObject?>(null) }
    (live as? JsonObject)?.let { last = it }
    return last
}

fun stopwatchExtrapolateElapsed(elapsedMs: Long, startedAtMs: Long, running: Boolean, nowMs: Long): Long =
    if (running) elapsedMs + max(0L, nowMs - startedAtMs) else elapsedMs

fun formatMmSs(ms: Long): String {
    val s = (ms + 999) / 1000
    return if (s >= 3600) String.format(Locale.ROOT, "%02d:%02d:%02d", s / 3600, (s % 3600) / 60, s % 60)
    else String.format(Locale.ROOT, "%02d:%02d", s / 60, s % 60)
}

internal const val TICK_MIN_DELAY_MS = 16L
internal const val TICK_MAX_DELAY_MS = 1_000L

internal fun timerTickDelayMs(remainingMs: Long) =
    if (remainingMs <= 0L) TICK_MAX_DELAY_MS else (((remainingMs - 1L) % 1000L) + 1L).coerceIn(TICK_MIN_DELAY_MS, TICK_MAX_DELAY_MS)

internal fun stopwatchTickDelayMs(elapsedMs: Long) =
    if (elapsedMs <= 0L) TICK_MIN_DELAY_MS else (1000L - ((elapsedMs - 1L) % 1000L)).coerceIn(TICK_MIN_DELAY_MS, TICK_MAX_DELAY_MS)

fun parseDurationString(str: String?): Long {
    val s = str?.trim().orEmpty().ifEmpty { return 300_000L }
    s.toLongOrNull()?.let { return it * 1000L }
    val p = s.split(":").map { it.trim().toLongOrNull() ?: 0L }
    return when (p.size) { 2 -> (p[0] * 60 + p[1]) * 1000L; 3 -> (p[0] * 3600 + p[1] * 60 + p[2]) * 1000L; else -> 300_000L }
}

private fun JsonObject?.bool(k: String) = this?.get(k)?.jsonPrimitive?.booleanOrNull ?: false
private fun JsonObject?.long(k: String) = this?.get(k)?.jsonPrimitive?.longOrNull

@Composable
private fun ToolTileBox(
    tileId: Long, onPress: () -> Unit, onGesture: (String) -> Unit, modifier: Modifier = Modifier,
    backdrop: (@Composable () -> Unit)? = null, content: @Composable ColumnScope.() -> Unit,
) {
    Box(
        modifier.fillMaxSize().pointerInput(tileId) {
            detectTapGestures(onTap = { onPress() }, onDoubleTap = { onGesture("double-tap") }, onLongPress = { onGesture("long-press") })
        },
        Alignment.Center,
    ) {
        backdrop?.invoke()
        Column(Modifier.padding(6.dp), horizontalAlignment = Alignment.CenterHorizontally, content = content)
    }
}

@Composable
private fun TimeFace(primary: String, status: String, titleColor: Color) {
    Text(primary, color = titleColor, fontSize = 24.sp, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center)
    Spacer(Modifier.height(4.dp))
    Text(status, color = titleColor.copy(alpha = 0.75f), fontSize = 11.sp, textAlign = TextAlign.Center)
}

@Composable
fun ToolClockTile(tile: Tile, titleColor: Color, modifier: Modifier = Modifier) {
    val twelveHour = tile.param("format") == "12h"
    val showSeconds = tile.param("seconds") in listOf("yes", "true", "1")
    val showDate = tile.param("date") in listOf("yes", "true", "1")
    val tzId = tile.param("timezone")
    var now by remember { mutableStateOf(Calendar.getInstance()) }
    LaunchedEffect(showSeconds, tzId) {
        while (true) {
            val cal = if (!tzId.isNullOrBlank()) Calendar.getInstance(TimeZone.getTimeZone(tzId)) else Calendar.getInstance()
            now = cal
            val ms = cal.get(Calendar.MILLISECOND)
            delay(if (showSeconds) 1000L - ms else 60_000L - (cal.get(Calendar.SECOND) * 1000L + ms))
        }
    }
    fun fmt(pat: String) = SimpleDateFormat(pat, Locale.getDefault()).apply { if (!tzId.isNullOrBlank()) timeZone = TimeZone.getTimeZone(tzId) }
    val pattern = when { twelveHour && showSeconds -> "hh:mm:ss a"; twelveHour -> "hh:mm a"; showSeconds -> "HH:mm:ss"; else -> "HH:mm" }
    val timeFormat = remember(pattern, tzId) { fmt(pattern) }; val dateFormat = remember(tzId) { fmt("EEE, d MMM") }
    Box(modifier.fillMaxSize().padding(8.dp), Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(timeFormat.format(now.time), color = titleColor, fontSize = if (showSeconds) 20.sp else 26.sp, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center)
            if (showDate) Text(dateFormat.format(now.time), color = titleColor.copy(alpha = 0.8f), fontSize = 12.sp, textAlign = TextAlign.Center, modifier = Modifier.padding(top = 4.dp))
        }
    }
}

@Composable
fun ToolTimerTile(tile: Tile, live: JsonElement?, titleColor: Color, onPress: () -> Unit, onGesture: (String) -> Unit, modifier: Modifier = Modifier) {
    val obj = rememberToolState(live)
    val running = obj.bool("running"); val finished = obj.bool("finished")
    val startedAtMs = obj.long("startedAtMs") ?: 0L; val elapsedMs = obj.long("elapsedMs") ?: 0L
    val durationMs = obj.long("durationMs") ?: parseDurationString(tile.param("duration"))
    var nowTick by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(running, finished, startedAtMs, elapsedMs, durationMs) {
        nowTick = System.currentTimeMillis()
        while (running) {
            val left = timerExtrapolateRemaining(durationMs, elapsedMs, startedAtMs, true, finished, nowTick)
            if (left <= 0L) break
            delay(timerTickDelayMs(left)); nowTick = System.currentTimeMillis()
        }
    }
    val remaining = timerExtrapolateRemaining(durationMs, elapsedMs, startedAtMs, running, finished, nowTick)
    val isFinished = finished || (remaining == 0L && durationMs > 0 && (running || elapsedMs >= durationMs))
    val status = stringResource(when { isFinished -> R.string.tile_timer_finished; running -> R.string.tile_running; elapsedMs > 0 -> R.string.tile_paused; else -> R.string.tile_ready })
    ToolTileBox(tile.id, onPress, onGesture, modifier, backdrop = if (isFinished) ({ TimerFlash() }) else null) {
        TimeFace(formatMmSs(remaining), status, titleColor)
    }
}

@Composable
private fun TimerFlash() {
    val alpha = rememberInfiniteTransition(label = "timerFlash").animateFloat(0f, 0.85f, infiniteRepeatable(tween(400), RepeatMode.Reverse), label = "flashAlpha")
    Box(Modifier.fillMaxSize().drawBehind { drawRect(Color(0xFFE74C3C).copy(alpha = alpha.value)) })
}

@Composable
fun ToolStopwatchTile(tile: Tile, live: JsonElement?, titleColor: Color, onPress: () -> Unit, onGesture: (String) -> Unit, modifier: Modifier = Modifier) {
    val obj = rememberToolState(live)
    val running = obj.bool("running"); val startedAtMs = obj.long("startedAtMs") ?: 0L; val elapsedMs = obj.long("elapsedMs") ?: 0L
    var nowTick by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(running, startedAtMs, elapsedMs) {
        nowTick = System.currentTimeMillis()
        while (running) {
            delay(stopwatchTickDelayMs(stopwatchExtrapolateElapsed(elapsedMs, startedAtMs, true, nowTick)))
            nowTick = System.currentTimeMillis()
        }
    }
    val elapsed = stopwatchExtrapolateElapsed(elapsedMs, startedAtMs, running, nowTick)
    val status = when { running -> stringResource(R.string.tile_running); elapsed > 0 -> stringResource(R.string.tile_paused); else -> "00:00" }
    ToolTileBox(tile.id, onPress, onGesture, modifier) { TimeFace(formatMmSs(elapsed), status, titleColor) }
}

@Composable
fun ToolCounterTile(tile: Tile, live: JsonElement?, titleColor: Color, onPress: () -> Unit, onGesture: (String) -> Unit, modifier: Modifier = Modifier) {
    val count = rememberToolState(live).long("count") ?: tile.param("start_value")?.toLongOrNull() ?: 0L
    val label = tile.param("label")?.ifBlank { null } ?: stringResource(R.string.tile_counter_default)
    ToolTileBox(tile.id, onPress, onGesture, modifier) {
        Text(label, color = titleColor.copy(alpha = 0.8f), fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
        Spacer(Modifier.height(2.dp))
        Text(count.toString(), color = titleColor, fontSize = 32.sp, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center)
    }
}
