package app.pulpit.mobile.ui

import android.content.Context
import android.os.SystemClock
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.pulpit.mobile.proto.ChannelInfo
import app.pulpit.mobile.proto.Tile
import kotlinx.coroutines.delay
import kotlinx.serialization.json.*
import java.text.SimpleDateFormat
import java.util.*
import kotlin.math.*

@Composable
fun RingSpinner(modifier: Modifier = Modifier) =
    Canvas(modifier.size(34.dp)) { drawArc(Color.White, -90f, 300f, false, style = Stroke(6f, cap = StrokeCap.Round)) }

val CLOCK_STYLES = listOf("icon", "big", "analog", "date")

private fun clockText(cal: Calendar, h12: Boolean): String {
    val m = cal.get(Calendar.MINUTE).toString().padStart(2, '0')
    val h = cal.get(Calendar.HOUR_OF_DAY)
    return if (h12) "${if (h % 12 == 0) 12 else h % 12}:$m ${if (cal.get(Calendar.AM_PM) == Calendar.AM) "AM" else "PM"}"
    else "${h.toString().padStart(2, '0')}:$m"
}

private fun hand(c: Offset, deg: Double, len: Float) =
    Math.toRadians(deg).let { a -> c + Offset((len * sin(a)).toFloat(), (-len * cos(a)).toFloat()) }

@Composable
private fun OneLine(
    text: String, size: TextUnit, color: Color, modifier: Modifier = Modifier,
    weight: FontWeight? = null, letterSpacing: TextUnit = TextUnit.Unspecified, maxLines: Int = 1, lineHeight: TextUnit = TextUnit.Unspecified,
) = Text(text, modifier, color, size, fontWeight = weight, letterSpacing = letterSpacing, lineHeight = lineHeight, overflow = TextOverflow.Ellipsis, maxLines = maxLines)

@Composable
fun ClockTile(tile: Tile, icon: String, iconFamily: FontFamily, titleColor: Color, modifier: Modifier = Modifier) {
    val prefs = LocalContext.current.let { ctx -> remember(tile.id) { ctx.getSharedPreferences("pulpit", Context.MODE_PRIVATE) } }
    var style by remember(tile.id) { mutableStateOf(prefs.getString("clock_style_${tile.id}", "icon") ?: "icon") }
    var now by remember(tile.id) { mutableStateOf(Calendar.getInstance()) }
    LaunchedEffect(tile.id) {
        while (true) {
            now = Calendar.getInstance()
            delay(60_000L - (now.get(Calendar.SECOND) * 1000L + now.get(Calendar.MILLISECOND)))
        }
    }
    Box(
        modifier.fillMaxSize().pointerInput(tile.id) {
            detectTapGestures(onTap = {
                style = CLOCK_STYLES[(CLOCK_STYLES.indexOf(style) + 1) % CLOCK_STYLES.size]
                prefs.edit().putString("clock_style_${tile.id}", style).apply()
            })
        },
        Alignment.Center,
    ) {
        val text = clockText(now, tile.param("clock_format") == "12h")
        when (style) {
            "big" -> Text(text, fontSize = 30.sp, fontWeight = FontWeight.Bold, color = titleColor)
            "analog" -> Canvas(Modifier.fillMaxSize().padding(12.dp)) {
                val sw = 4f; val r = min(size.width, size.height) / 2f - sw; val c = Offset(size.width / 2f, size.height / 2f); val m = now.get(Calendar.MINUTE)
                drawCircle(titleColor, r, c, style = Stroke(sw))
                repeat(4) { i -> drawLine(titleColor, hand(c, i * 90.0, r * 0.82f), hand(c, i * 90.0, r), sw, StrokeCap.Round) }
                drawLine(titleColor, c, hand(c, (now.get(Calendar.HOUR_OF_DAY) % 12) * 30.0 + m * 0.5, r * 0.5f), sw * 1.6f, StrokeCap.Round)
                drawLine(titleColor, c, hand(c, m * 6.0, r * 0.78f), sw, StrokeCap.Round); drawCircle(titleColor, sw * 1.2f, c)
            }
            "date" -> Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(text, fontSize = 20.sp, fontWeight = FontWeight.Bold, color = titleColor)
                Text(SimpleDateFormat("EEE d.MM", Locale.getDefault()).format(now.time), fontSize = 11.sp, color = titleColor.copy(alpha = 0.75f))
            }
            else -> Column(horizontalAlignment = Alignment.CenterHorizontally) {
                if (icon.isNotEmpty()) Text(icon, fontFamily = iconFamily, fontSize = 20.sp, color = titleColor)
                Text(text, fontSize = 18.sp, fontWeight = FontWeight.Bold, color = titleColor)
            }
        }
    }
}

@Composable
fun GraphTile(tile: Tile, history: SeriesWindow, liveText: String?, channel: ChannelInfo?, titleColor: Color, modifier: Modifier = Modifier) {
    val lineColor = titleColor.copy(alpha = 0.95f)
    val title = tile.style?.title ?: channel?.title
    val max = graphMax(channel); val suffix = channel?.suffix.orEmpty()
    val value = history.points.lastOrNull()?.let(::pointText) ?: liveText.orEmpty()
    Column(modifier.fillMaxSize()) {
        Column(Modifier.fillMaxWidth().padding(start = 8.dp, top = 6.dp, end = 8.dp, bottom = 4.dp)) {
            if (!title.isNullOrEmpty()) OneLine(title, 12.sp, titleColor.copy(alpha = 0.85f), weight = FontWeight.Medium)
            Row {
                OneLine(value + if (max != null && suffix != "%") "" else suffix, 22.sp, titleColor, Modifier.alignByBaseline(), FontWeight.Bold)
                if (max != null && suffix != "%") OneLine(" / ${pointText(max)} $suffix", 12.sp, titleColor.copy(alpha = 0.85f), Modifier.alignByBaseline())
            }
        }
        Canvas(Modifier.fillMaxWidth().weight(1f)) {
            val pts = if (max != null) gaugePoints(history.points, max) else sparkPoints(history.points)
            if (max != null) drawRect(titleColor.copy(alpha = 0.10f))
            if (pts.size < 2) return@Canvas
            val line = Path().apply {
                pts.forEachIndexed { i, (px, py) ->
                    val x = (px * size.width).toFloat(); val y = (py * size.height).toFloat()
                    if (i == 0) moveTo(x, y) else lineTo(x, y)
                }
            }
            val startX = (pts.first().first * size.width).toFloat()
            drawPath(Path().apply { addPath(line); lineTo(size.width, size.height); lineTo(startX, size.height); close() }, titleColor.copy(alpha = 0.30f))
            drawPath(line, lineColor, style = Stroke(2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round))
        }
    }
}

/** Samples a bounded graph shows; the slots are fixed so the line scrolls instead of being re-stretched. */
internal const val GAUGE_SLOTS = 60

/** Full scale of a bounded channel, null when the graph has to fit its own samples. */
internal fun graphMax(channel: ChannelInfo?): Double? = channel?.max?.takeIf { it > 0 } ?: if (channel?.suffix == "%") 100.0 else null

internal fun pointText(v: Double): String = if (v == floor(v) && !v.isInfinite()) v.toLong().toString() else v.toString()

/** 0..max against a time axis pinned to the right edge, as x/y fractions of the canvas. */
internal fun gaugePoints(history: List<Double>, max: Double): List<Pair<Double, Double>> {
    val pts = history.takeLast(GAUGE_SLOTS)
    val top = maxOf(max, pts.maxOrNull() ?: max)
    return pts.mapIndexed { i, v -> 1.0 - (pts.size - 1 - i) / (GAUGE_SLOTS - 1.0) to 0.98 - (v / top).coerceIn(0.0, 1.0) * 0.96 }
}

internal fun sparkPoints(history: List<Double>): List<Pair<Double, Double>> {
    val pts = downsample(history, 40)
    if (pts.size < 2) return emptyList()
    val min = pts.min(); val span = (pts.max() - min).takeIf { it != 0.0 } ?: 1.0
    return pts.mapIndexed { i, v -> i / (pts.size - 1.0) to sparkY(v, min, span) }
}

internal fun sparkY(v: Double, min: Double, span: Double) = 0.95 - ((v - min) / span) * 0.90

internal fun downsample(history: List<Double>, max: Int): List<Double> {
    if (history.size <= max) return history
    val b = history.size.toDouble() / max
    return List(max) { i -> history.subList(floor(i * b).toInt(), minOf(ceil((i + 1) * b).toInt(), history.size)).average() }
}

@Composable
fun KnobTile(
    tile: Tile, iconColor: Color, titleColor: Color, liveValue: Double?,
    onSlider: (Float) -> Unit, onGesture: (String) -> Unit = {}, modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current; val onStepTick = remember(haptics) { { haptics.sliderTick() } }
    val slide = remember(tile.id) { SlideDragController() }
    val live by rememberUpdatedState(liveValue); val sendSlide by rememberUpdatedState(onSlider)
    val sendGesture by rememberUpdatedState(onGesture); val currentTile by rememberUpdatedState(tile)
    val value = slide.current(liveValue)
    LaunchedEffect(liveValue) { slide.onLive(liveValue) }
    val arcColor = tile.style?.color2?.let { hex(it, titleColor) } ?: titleColor

    Box(
        modifier.fillMaxSize().pointerInput(tile.id) {
            detectDragGestures(
                onDrag = { change, _ ->
                    change.consume()
                    val pos = change.position - Offset(size.width / 2f, size.height / 2f)
                    val angle = (Math.toDegrees(atan2(pos.x.toDouble(), -pos.y.toDouble())) + 360.0) % 360.0
                    val radius = max(1.0, hypot(pos.x.toDouble(), pos.y.toDouble())); val cur = slide.current(live)
                    val scaled = if (radius < radius.coerceAtMost(size.width / 2.0) * 0.25) cur
                    else (((angle - 135.0 + 360.0) % 360.0) / 270.0).coerceIn(0.0, 1.0).toFloat()
                    if (scaled != cur) slide.move(scaled, onStepTick, sendSlide)
                },
                onDragEnd = { slide.end(live, sendSlide) }, onDragCancel = { slide.cancel(live, sendSlide) },
            )
        }.doubleTapReset(tile, slide, { live }, { currentTile }, haptics, { sendGesture }),
        Alignment.Center,
    ) {
        Canvas(Modifier.fillMaxSize().padding(10.dp)) {
            val sw = 10f
            drawArc(titleColor.copy(alpha = 0.25f), 135f, 270f, false, style = Stroke(sw))
            drawArc(arcColor, 135f, 270f * value, false, style = Stroke(sw))
            val ang = Math.toRadians(135.0 + 270.0 * value); val r = min(size.width, size.height) / 2f - sw
            drawCircle(iconColor, sw, Offset(center.x + r * cos(ang).toFloat(), center.y + r * sin(ang).toFloat()))
        }
        val d = value.toDouble()
        Text(if (d == ceil(d)) d.toInt().toString() else "%.1f".format(d), fontSize = 16.sp, fontWeight = FontWeight.Bold, color = titleColor)
    }
}

@Composable
fun ListTile(tile: Tile, items: TileItems, titleColor: Color, onPress: () -> Unit, modifier: Modifier = Modifier) {
    var selected by remember(tile.id) { mutableIntStateOf(-1) }
    Column(modifier.fillMaxSize().padding(4.dp).clip(RoundedCornerShape(6.dp)).background(titleColor.copy(alpha = 0.08f))) {
        tile.style?.title?.takeIf { it.isNotEmpty() }?.let { OneLine(it, 11.sp, titleColor, Modifier.padding(start = 6.dp, top = 4.dp)) }
        LazyColumn(Modifier.fillMaxSize()) {
            itemsIndexed(items.values) { i, item ->
                Row(
                    Modifier.fillMaxWidth().clickable { selected = i; onPress() }
                        .background(if (i == selected) titleColor.copy(alpha = 0.25f) else Color.Transparent).padding(6.dp, 3.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) { OneLine(item, 12.sp, titleColor) }
            }
        }
    }
}

fun listItems(tile: Tile, live: JsonElement?): List<String> {
    val fromManifest = ((tile.params as? JsonObject)?.get("items") as? JsonArray)?.mapNotNull {
        when (it) {
            is JsonPrimitive -> it.content
            is JsonObject -> it["label"]?.let { l -> runCatching { l.jsonPrimitive.content }.getOrNull() }
            else -> null
        }
    }
    return if (!fromManifest.isNullOrEmpty()) fromManifest
    else (live as? JsonArray)?.mapNotNull { runCatching { it.jsonPrimitive.content }.getOrNull() }.orEmpty()
}

// -- Status tiles (ai-dev agents, plan limits, media now-playing) -----------

private val HASH_SHAPE = Regex("^[0-9a-fA-F]{8,64}$")
private fun JsonObject.str(k: String) = runCatching { this[k]?.jsonPrimitive?.contentOrNull }.getOrNull()

fun statusData(tile: Tile, live: JsonElement?): StatusData? {
    val obj = live as? JsonObject ?: return null
    val parsed = (obj["rows"] as? JsonArray)?.mapNotNull { el ->
        val r = el as? JsonObject ?: return@mapNotNull null
        val st = r.str("state").orEmpty()
        StatusRow(r.str("label").orEmpty(), r.str("value").orEmpty(), st.ifEmpty { "off" }, r["percent"]?.jsonPrimitive?.doubleOrNull, r.str("provider").orEmpty(), st == "header")
    }.orEmpty().ifEmpty { return null }

    val windows = ((tile.params as? JsonObject)?.get("windows") as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }
    val rows = parsed.filterNot { r -> windows != null && ((r.label.endsWith(" 5h") && "5h" !in windows) || (r.label.endsWith(" week") && "week" !in windows)) }
    val compact = (obj["compact"] as? JsonArray)?.mapNotNull { el ->
        val c = el as? JsonObject ?: return@mapNotNull null
        val prov = c.str("provider") ?: return@mapNotNull null
        StatusCompact(prov, c["count"]?.jsonPrimitive?.intOrNull ?: 0, c.str("state") ?: "working")
    }.orEmpty()
    val summary = if (obj["hide_summary"]?.jsonPrimitive?.booleanOrNull == true) "" else {
        rows.filter { it.percent != null }.maxByOrNull { it.percent ?: Double.NEGATIVE_INFINITY }
            ?.let { "${it.label} ${Math.round(it.percent ?: 0.0).toInt()}%" } ?: obj.str("summary").orEmpty()
    }
    val progress = (obj["progress"] as? JsonObject)?.let { p ->
        val pos = runCatching { p["position_ms"]?.jsonPrimitive?.doubleOrNull }.getOrNull()
        val dur = runCatching { p["duration_ms"]?.jsonPrimitive?.doubleOrNull }.getOrNull()
        val playing = runCatching { p["playing"]?.jsonPrimitive?.booleanOrNull }.getOrNull()
        if (pos != null && dur != null && playing != null && dur > 0.0) StatusProgress(pos.toLong(), dur.toLong(), playing) else null
    }
    return StatusData(
        rows, compact, summary, obj.str("row_style") ?: "name",
        obj.str("image")?.takeIf(HASH_SHAPE::matches), progress, obj.str("provider")?.trim()?.lowercase()?.takeIf { it.isNotEmpty() },
    )
}

internal fun statusProgressAt(progress: StatusProgress, receivedAtMs: Long, nowMs: Long): Long {
    val base = progress.positionMs.coerceIn(0L, progress.durationMs)
    return if (!progress.playing) base else minOf(progress.durationMs, base + (nowMs - receivedAtMs).coerceAtLeast(0L))
}

internal fun mmss(ms: Long) = (ms / 1000L).coerceAtLeast(0L).let { "${it / 60L}:${(it % 60L).toString().padStart(2, '0')}" }
fun laneProvider(label: String) = label.split(" ").firstOrNull()?.lowercase().orEmpty().let { if (it == "glm") "zcode" else it }
fun statusColor(state: String) = when (state) {
    "working", "ok" -> Color(0xFF2ECC71); "attention", "warn" -> Color(0xFFF39C12)
    "high", "error" -> Color(0xFFE74C3C); else -> Color(0xFF95A5A6)
}

private val providerPaths = mapOf(
    "zcode" to "M12.606 1.806l-1.677 2.388c-0.258 0.374-0.697 0.606-1.161 0.606h-9.162V1.794C0.594 1.806 12.606 1.806 12.606 1.806zM24 1.806L9.6 22.206 0 22.206 14.4 1.806zM11.394 22.206l1.69-2.4c0.258-0.374 0.697-0.606 1.161-0.606h9.149v3.006H11.394z",
    "claude" to "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z",
    "codex" to "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z",
    "opencode" to "M22 24H2V0h20zM17 4.8H7v14.4h10z",
    "antigravity" to "M0.0 21.11 1.62 19.49 3.25 16.78 4.69 12.81 6.68 5.41 8.12 2.35 9.38 0.9 10.83 0.18 12.63 0.0 14.26 0.54 15.34 1.44 16.96 4.15 20.21 15.16 21.65 18.23 23.1 19.85 23.1 20.21 24.0 20.93 24.0 22.02 22.38 22.2 21.11 21.11 20.75 21.11 18.77 18.95 15.7 13.71 14.8 12.81 13.35 12.09 10.83 12.09 9.38 12.81 7.76 14.62 5.23 19.13 2.71 21.65 1.8 22.2 0.54 22.38 0.0 22.02Z",
)

@Composable
private fun ProviderGlyph(provider: String, size: Dp, alpha: Float = 0.85f) {
    val d = providerPaths[provider.lowercase()] ?: return
    val path = remember(d) { androidx.core.graphics.PathParser.createPathFromPathData(d) }
    val paint = remember(alpha) { android.graphics.Paint().apply { style = android.graphics.Paint.Style.FILL; isAntiAlias = true; color = Color.White.copy(alpha = alpha).toArgb() } }
    Canvas(Modifier.size(size)) { scale(size.toPx() / 24f) { drawIntoCanvas { it.nativeCanvas.drawPath(path, paint) } } }
}

@Composable private fun StatusDot(state: String) = Box(Modifier.size(8.dp).clip(RoundedCornerShape(50)).background(statusColor(state)))
@Composable private fun ProgressBar(fraction: Float, fillColor: Color, trackColor: Color, height: Dp, corner: Dp, modifier: Modifier = Modifier) =
    Box(modifier.height(height).clip(RoundedCornerShape(corner)).background(trackColor)) { Box(Modifier.fillMaxWidth(fraction.coerceIn(0f, 1f)).height(height).background(fillColor)) }

@Composable
fun StatusTile(tile: Tile, data: StatusData, titleColor: Color, modifier: Modifier = Modifier, art: ImageBitmap? = null, receivedAtMs: Long = 0L) {
    val compact = data.compact.isNotEmpty() && (tile.h <= 1 || data.rows.size > tile.h * 4)
    val mini = !compact && tile.w <= 1 && tile.h <= 1 && data.rows.any { it.percent != null }
    when {
        compact -> Row(modifier.fillMaxSize(), Arrangement.spacedBy(20.dp, Alignment.CenterHorizontally), Alignment.CenterVertically) {
            data.compact.forEach { c ->
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    ProviderGlyph(c.provider, 34.dp)
                    Row(Modifier.padding(top = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                        StatusDot(c.state); Spacer(Modifier.size(5.dp))
                        Text(c.count.toString(), fontSize = 12.sp, fontWeight = FontWeight.Bold, color = Color.White.copy(alpha = 0.9f))
                    }
                }
            }
        }
        mini -> Column(modifier.fillMaxSize().padding(8.dp), Arrangement.spacedBy(10.dp, Alignment.CenterVertically)) {
            val accent = Color(0xFF1ABC9C)
            data.rows.forEach { r ->
                val pct = r.percent ?: return@forEach
                Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(6.dp), Alignment.CenterVertically) {
                    ProviderGlyph(r.provider.ifEmpty { laneProvider(r.label) }, 12.dp, alpha = 0.8f)
                    ProgressBar((pct / 100.0).toFloat(), accent, accent.copy(alpha = 0.18f), 8.dp, 2.dp, Modifier.weight(1f))
                    Text("${pct.roundToInt()}%", fontSize = 11.5.sp, fontWeight = FontWeight.Bold, color = accent)
                }
            }
        }
        art != null || data.progress != null -> StatusMediaView(tile, data, art, receivedAtMs, modifier)
        else -> StatusDetailView(data, titleColor, modifier)
    }
}

@Composable
private fun StatusDetailView(data: StatusData, titleColor: Color, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxSize().padding(9.dp, 6.dp), Arrangement.spacedBy(5.dp, Alignment.CenterVertically)) {
        data.rows.forEach { row ->
            Column {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    val prov = row.provider.ifEmpty { laneProvider(row.label) }
                    val showMark = !row.isHeader && data.rowStyle == "logo" && prov.lowercase() in providerPaths
                    if (!row.isHeader) {
                        StatusDot(row.state); Spacer(Modifier.size(7.dp))
                        if (showMark) { ProviderGlyph(prov, 17.dp, alpha = 0.72f); Spacer(Modifier.size(7.dp)) }
                    }
                    if (!showMark) OneLine(
                        row.label, if (row.isHeader) 9.5.sp else 11.sp, titleColor.copy(alpha = if (row.isHeader) 0.55f else 1f),
                        Modifier.weight(1f, fill = false), if (row.isHeader) FontWeight.Bold else FontWeight.SemiBold, if (row.isHeader) 0.6.sp else 0.sp,
                    )
                    if (row.value.isNotEmpty()) {
                        Spacer(Modifier.size(6.dp))
                        val vc = when (row.state) { "working", "ok", "attention", "warn" -> statusColor(row.state); "done" -> Color.White.copy(alpha = 0.55f); else -> Color.White.copy(alpha = 0.85f) }
                        Text(row.value, fontSize = 10.5.sp, color = vc, maxLines = 1)
                    }
                }
                row.percent?.let { ProgressBar((it / 100.0).toFloat(), statusColor(row.state), Color.White.copy(alpha = 0.15f), 2.dp, 1.dp, Modifier.fillMaxWidth().padding(top = 3.dp)) }
            }
        }
        if (data.summary.isNotEmpty()) Column {
            Box(Modifier.fillMaxWidth().height(1.dp).background(Color.White.copy(alpha = 0.14f)))
            OneLine(data.summary, 10.5.sp, Color.White.copy(alpha = 0.8f), Modifier.padding(top = 4.dp))
        }
    }
}

private fun StatusData.rowValue(name: String) = rows.firstOrNull { it.label.equals(name, true) }?.value.orEmpty()

@Composable
private fun StatusMediaView(tile: Tile, data: StatusData, art: ImageBitmap?, receivedAtMs: Long, modifier: Modifier = Modifier) {
    val wide = tile.w >= 2 && tile.h >= 2; val titleLines = if (tile.h >= 2) 2 else 1
    val pad = Modifier.fillMaxSize().padding(9.dp, 6.dp)
    val textAndBar: @Composable () -> Unit = {
        val title = data.rowValue("Track"); val artist = data.rowValue("Artist")
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (title.isNotEmpty()) OneLine(title, 12.sp, Color.White, weight = FontWeight.Bold, maxLines = titleLines, lineHeight = 15.sp)
            if (artist.isNotEmpty()) OneLine(artist, 10.5.sp, Color.White.copy(alpha = 0.65f))
            if (wide) {
                val extras = data.rows.filter { r -> listOf("Track", "Artist", "Album").none { r.label.equals(it, true) } && !(data.provider == "spotify" && r.label.equals("App", true)) }
                buildList {
                    data.rowValue("Album").takeIf { it.isNotEmpty() }?.let(::add)
                    extras.forEach { r -> add(if (r.label.isNotEmpty()) "${r.label}: ${r.value}" else r.value) }
                }.forEach { OneLine(it, 10.sp, Color.White.copy(alpha = 0.45f)) }
            }
        }
        data.progress?.let { StatusMediaBar(it, receivedAtMs, tile.w >= 2) }
    }
    Box(modifier.fillMaxSize()) {
        if (tile.w > tile.h) Row(pad, Arrangement.spacedBy(9.dp), Alignment.CenterVertically) {
            art?.let { Image(it, null, contentScale = ContentScale.Fit, modifier = Modifier.weight(0.42f).fillMaxHeight()) }
            Column(Modifier.weight(0.58f), Arrangement.spacedBy(5.dp, Alignment.CenterVertically)) { textAndBar() }
        } else Column(pad, Arrangement.spacedBy(5.dp)) {
            art?.let { Image(it, null, contentScale = ContentScale.Fit, modifier = Modifier.fillMaxWidth().weight(1f)) }
            textAndBar()
        }
        if (art != null && data.provider == "spotify") {
            Text("\uf1bc", fontFamily = FaBrands, fontSize = 12.sp, color = Color.White.copy(alpha = 0.8f), modifier = Modifier.align(Alignment.TopEnd).padding(6.dp))
        }
    }
}

@Composable
private fun StatusMediaBar(progress: StatusProgress, receivedAtMs: Long, showTimes: Boolean) {
    var nowMs by remember(progress) { mutableLongStateOf(SystemClock.elapsedRealtime()) }
    if (progress.playing) {
        val lifecycle = LocalLifecycleOwner.current.lifecycle
        LaunchedEffect(progress, lifecycle) { lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { while (true) { nowMs = SystemClock.elapsedRealtime(); delay(1_000L) } } }
    }
    val posMs = statusProgressAt(progress, receivedAtMs, nowMs)
    Row(verticalAlignment = Alignment.CenterVertically) {
        ProgressBar(posMs.toFloat() / progress.durationMs.toFloat(), Color.White.copy(alpha = 0.75f), Color.White.copy(alpha = 0.15f), 2.dp, 1.dp, Modifier.weight(1f))
        if (showTimes) { Spacer(Modifier.size(6.dp)); Text("${mmss(posMs)} / ${mmss(progress.durationMs)}", fontSize = 9.5.sp, color = Color.White.copy(alpha = 0.7f)) }
    }
}
