package app.pulpit.mobile.ui

import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import app.pulpit.mobile.R
import app.pulpit.mobile.proto.ChannelInfo
import app.pulpit.mobile.proto.Tile
import app.pulpit.mobile.proto.V2
import kotlinx.serialization.json.JsonElement

val FaBrands = FontFamily(Font(R.font.fa_brands_400))
val FaSolid = FontFamily(Font(R.font.fa_solid_900))
fun faFamily(prefix: String?) = if (prefix == "fab") FaBrands else FaSolid
fun hex(color: String?, fallback: Color) = color?.let { runCatching { Color(android.graphics.Color.parseColor(it.trim())) }.getOrNull() } ?: fallback

private val KeyRim = Color.White.copy(alpha = 0.1f)
private val PressBounce = spring<Float>(Spring.DampingRatioLowBouncy, Spring.StiffnessMedium)
private val PressBounceDp = spring<Dp>(Spring.DampingRatioLowBouncy, Spring.StiffnessMedium)

internal fun tileIconScale(w: Int, h: Int) = minOf(1.6f, 1f + 0.25f * (maxOf(1, w) - 1) + 0.25f * (maxOf(1, h) - 1))

fun templateFor(tile: Tile): String = when (tile.widgetHint()) {
    "clock", "tool-clock", "tool-timer", "tool-stopwatch", "tool-counter", "pet" -> tile.widgetHint()!!
    else -> if (tile.kind in setOf(V2.KIND_SLIDER, V2.KIND_KNOB, V2.KIND_GRAPH, V2.KIND_LIST, V2.KIND_TOGGLE)) tile.kind else "button"
}

internal fun Modifier.doubleTapReset(
    tile: Tile, slide: SlideDragController, live: () -> Double?,
    currentTile: () -> Tile, haptics: Haptics, onGesture: () -> (String) -> Unit,
): Modifier = if (tile.interacts(V2.INT_DOUBLE_TAP)) pointerInput(tile.id, tile.interactions) {
    detectTapGestures(onDoubleTap = { haptics.heavy(); currentTile().sliderDefault()?.let { slide.snap(it, live()) }; onGesture()(V2.INT_DOUBLE_TAP) })
} else this

@Composable
fun Tile(
    tile: Tile, active: Boolean, liveText: String?, liveValue: Double?, series: SeriesWindow,
    channel: ChannelInfo? = null, items: TileItems, status: StatusData? = null,
    image: ImageBitmap? = null, image2: ImageBitmap? = null, statusImage: ImageBitmap? = null,
    statusReceivedAtMs: Long = 0L, liveElement: JsonElement? = null, labelText: String? = null,
    onPressStart: () -> Unit, onPressEnd: () -> Unit, onSlider: (Float) -> Unit,
    onGesture: (String) -> Unit = {}, modifier: Modifier = Modifier,
) {
    val st = tile.style
    val discordKind = when (tile.state?.channel?.removePrefix("ext.")) { "toggle-microphone" -> "mic"; "toggle-headphone" -> "headphone"; else -> null }
    val muted = discordKind != null && liveText == "OFF"
    fun <T> pick(a: T?, b: T?) = if (active) b ?: a else a

    val baseColor = remember(st?.color) { hex(st?.color, DeckColors.tileFallback) }
    val activeColor = remember(st?.color2, baseColor) { hex(st?.color2, baseColor) }
    val color = when { muted -> Color(0xFFED4245); active -> activeColor; else -> baseColor }
    val icon = when (discordKind) { "mic" -> if (muted) "\uf131" else "\uf130"; "headphone" -> if (muted) "\uf2a4" else "\uf025"; else -> pick(st?.icon, st?.icon2).orEmpty() }
    val iconFamily = faFamily(st?.iconFamily)
    val iconColor = remember(pick(st?.iconColor, st?.iconColor2)) { hex(pick(st?.iconColor, st?.iconColor2), Color.White) }
    val titleColor = remember(pick(st?.titleColor, st?.titleColor2)) { hex(pick(st?.titleColor, st?.titleColor2), Color.White) }
    val borderColor = pick(st?.borderColor, st?.borderColor2)
    val borderStroke = remember(borderColor) { hex(borderColor, Color.Transparent) }
    val titleBox = remember(pick(st?.titleBoxColor, st?.titleBoxColor2)) { pick(st?.titleBoxColor, st?.titleBoxColor2)?.let { hex(it, Color.Transparent) } }
    val shape = if ((pick(st?.shape, st?.shape2)?.toIntOrNull() ?: 0) == 1) CircleShape else RoundedCornerShape(8.dp)
    val titlePos = pick(st?.titlePosition, st?.titlePosition2) ?: 0
    val face = if (active) image2 ?: image else image

    val template = templateFor(tile)
    var pressed by remember(tile.id) { mutableStateOf(false) }
    val scale = animateFloatAsState(if (pressed) 0.96f else 1f, if (pressed) tween(80) else PressBounce, label = "scale")
    val sink = animateDpAsState(if (pressed) 2.dp else 0.dp, if (pressed) tween(80) else PressBounceDp, label = "sink")
    val scrim = animateFloatAsState(if (pressed) 0.12f else 0f, tween(80), label = "scrim")
    val shadowAlpha = animateFloatAsState(if (pressed) 0.28f else 0.45f, tween(80), label = "shadow")

    Box(modifier.graphicsLayer { scaleX = scale.value; scaleY = scale.value }.aspectRatio(tile.w.toFloat() / tile.h.toFloat()).padding(3.dp)) {
        if (template != "graph" && template != "clock") {
            Box(Modifier.matchParentSize().offset(4.dp, 4.dp).clip(shape).drawBehind { drawRect(Color.Black.copy(alpha = shadowAlpha.value)) })
        }
        Box(
            Modifier.matchParentSize().offset { IntOffset(sink.value.roundToPx(), sink.value.roundToPx()) }.clip(shape).background(color)
                .then(if (borderColor != null) Modifier.border(2.dp, borderStroke) else Modifier)
                .drawBehind { drawRect(KeyRim, size = Size(size.width, 1.dp.toPx())); if (scrim.value > 0f) drawRect(Color.White.copy(alpha = scrim.value)) },
            Alignment.Center,
        ) {
            when (template) {
                "tool-clock" -> ToolClockTile(tile, titleColor)
                "tool-timer" -> ToolTimerTile(tile, liveElement, titleColor, onPressEnd, onGesture)
                "tool-stopwatch" -> ToolStopwatchTile(tile, liveElement, titleColor, onPressEnd, onGesture)
                "tool-counter" -> ToolCounterTile(tile, liveElement, titleColor, onPressEnd, onGesture)
                "pet" -> PetTile(tile, liveElement, onPressEnd, onGesture)
                "slider" -> SliderTile(tile, color, icon, iconFamily, iconColor, liveValue, labelText, onSlider, onGesture)
                "knob" -> KnobTile(tile, iconColor, titleColor, liveValue, onSlider, onGesture)
                "graph" -> GraphTile(tile, series, liveText, channel, titleColor)
                "clock" -> ClockTile(tile, icon, iconFamily, titleColor)
                "list" -> if (status != null) StatusTile(tile, status, titleColor, art = statusImage, receivedAtMs = statusReceivedAtMs) else ListTile(tile, items, titleColor, onPressEnd)
                else -> ButtonTile(
                    tile, icon, iconFamily, iconColor, titleColor, titlePos, titleBox, face, discordKind != null,
                    if (template == "toggle" && discordKind == null) liveText else null,
                    { pressed = true; onPressStart() }, { pressed = false; onPressEnd() }, { pressed = false }, onGesture,
                )
            }
        }
    }
}

@Composable
private fun ButtonTile(
    tile: Tile, unicode: String, iconFamily: FontFamily, iconColor: Color, titleColor: Color,
    titlePos: Int, titleBox: Color?, image: ImageBitmap?, iconOnly: Boolean, liveText: String?,
    onPressStart: () -> Unit, onPressEnd: () -> Unit, onPressCancel: () -> Unit, onGesture: (String) -> Unit,
) {
    val pressStart by rememberUpdatedState(onPressStart); val pressEnd by rememberUpdatedState(onPressEnd)
    val onGestureLatest by rememberUpdatedState(onGesture); val currentTile by rememberUpdatedState(tile)
    val tracker = remember(tile.id) { GestureTracker() }
    val tapFromDetector = tile.interacts(V2.INT_DOUBLE_TAP) && !tile.interacts(V2.INT_PRESS_END)
    val haptics = LocalHaptics.current
    val wantsSwipe = tile.interacts(V2.INT_SWIPE_LEFT) || tile.interacts(V2.INT_SWIPE_RIGHT)
    val title = if (iconOnly) "" else listOfNotNull(liveText, tile.style?.title).filter { it.isNotEmpty() }.joinToString("  ")
    val density = LocalDensity.current
    val glyphShadow = remember(density) { with(density) { Shadow(Color.Black.copy(alpha = 0.3f), Offset(0f, 1.dp.toPx()), 3.dp.toPx()) } }
    val labelShadow = remember(density) { with(density) { Shadow(Color.Black.copy(alpha = 0.45f), Offset(0f, 1.dp.toPx()), 2.dp.toPx()) } }

    Box(
        Modifier.fillMaxSize()
            .then(if (wantsSwipe) Modifier.pointerInput(tile.id) {
                var total = Offset.Zero
                detectDragGestures(
                    onDragStart = { tracker.reset(); total = Offset.Zero },
                    onDrag = { c, _ -> total += c.positionChange() },
                    onDragEnd = {
                        tracker.moved = true
                        val sw = classifySwipe(total.x, total.y, SWIPE_MIN_PX)
                        if (sw.isRecognized) haptics.heavy()
                        when (sw) { Swipe.Left -> onGestureLatest(V2.INT_SWIPE_LEFT); Swipe.Right -> onGestureLatest(V2.INT_SWIPE_RIGHT); Swipe.None -> {} }
                    },
                    onDragCancel = { tracker.moved = true },
                )
            } else Modifier)
            .pointerInput(tile.id, tile.interactions) {
                detectTapGestures(
                    onLongPress = if (tile.interacts(V2.INT_LONG_PRESS)) ({ tracker.longPressed = true; haptics.heavy(); onGestureLatest(V2.INT_LONG_PRESS) }) else null,
                    onDoubleTap = if (tile.interacts(V2.INT_DOUBLE_TAP)) ({ tracker.doubleTapped = true; haptics.heavy(); onGestureLatest(V2.INT_DOUBLE_TAP) }) else null,
                    onTap = if (tapFromDetector) ({ pressEnd() }) else null,
                    onPress = {
                        tracker.reset(); haptics.click(); pressStart()
                        var released = false
                        try { released = tryAwaitRelease() } finally {
                            val hasEnd = currentTile.interacts(V2.INT_PRESS_END)
                            val dec = releaseDecision(tracker.consumed, released, hasEnd, currentTile.interacts(V2.INT_PRESS_START) && hasEnd, currentTile.interacts(V2.INT_DOUBLE_TAP) && !hasEnd)
                            if (dec == ReleaseDecision.Fire) pressEnd() else onPressCancel()
                        }
                    },
                )
            },
        Alignment.Center,
    ) {
        if (image != null) Image(image, tile.style?.title, contentScale = ContentScale.Crop, modifier = Modifier.matchParentSize())
        else if (unicode.isNotEmpty()) Text(unicode, fontFamily = iconFamily, fontSize = (26f * tileIconScale(tile.w, tile.h)).sp, color = iconColor, style = LocalTextStyle.current.copy(shadow = glyphShadow))
        if (title.isNotEmpty()) {
            val align = when (titlePos) { 2 -> Alignment.TopCenter; 1 -> Alignment.Center; else -> Alignment.BottomCenter }
            Text(
                title, style = LocalTextStyle.current.copy(shadow = labelShadow), fontSize = if (liveText != null) 18.sp else 12.sp,
                color = titleColor, fontWeight = if (liveText != null) FontWeight.Bold else FontWeight.Normal,
                maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center,
                modifier = Modifier.align(align).then(titleBox?.let { Modifier.fillMaxWidth().background(it) } ?: Modifier).padding(4.dp, if (titleBox != null) 1.dp else 0.dp),
            )
        }
    }
}

@Composable
private fun SliderTile(
    tile: Tile, baseColor: Color, icon: String, iconFamily: FontFamily, iconColor: Color,
    liveValue: Double?, labelText: String?, onSlider: (Float) -> Unit, onGesture: (String) -> Unit = {},
) {
    val haptics = LocalHaptics.current; val onStepTick = remember(haptics) { { haptics.sliderTick() } }
    val slide = remember(tile.id) { SlideDragController() }
    val live by rememberUpdatedState(liveValue); val sendSlide by rememberUpdatedState(onSlider)
    val sendGesture by rememberUpdatedState(onGesture); val currentTile by rememberUpdatedState(tile)
    val value = slide.current(liveValue)
    LaunchedEffect(liveValue) { slide.onLive(liveValue) }
    val fill = tile.style?.color2?.let { hex(it, baseColor) }?.takeIf { it.copy(alpha = 1f) != baseColor.copy(alpha = 1f) } ?: Color.White.copy(alpha = 0.28f)

    Box(
        Modifier.fillMaxSize().pointerInput(tile.id) {
            detectDragGestures(
                onDragStart = { slide.start((1f - it.y / size.height).coerceIn(0f, 1f), sendSlide) },
                onDrag = { c, _ -> c.consume(); slide.move((1f - c.position.y / size.height).coerceIn(0f, 1f), onStepTick, sendSlide) },
                onDragEnd = { slide.end(live, sendSlide) }, onDragCancel = { slide.cancel(live, sendSlide) },
            )
        }.doubleTapReset(tile, slide, { live }, { currentTile }, haptics, { sendGesture }),
        Alignment.BottomCenter,
    ) {
        Box(Modifier.fillMaxWidth().fillMaxHeight(value).background(fill)) {
            Box(Modifier.align(Alignment.TopCenter).fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = 0.85f)))
        }
        if (icon.isNotEmpty()) Text(icon, fontFamily = iconFamily, fontSize = 22.sp, color = iconColor)
        if (!labelText.isNullOrEmpty()) Text(labelText, fontSize = 11.sp, fontWeight = FontWeight.Medium, color = Color.White.copy(alpha = 0.9f), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.align(Alignment.TopCenter).padding(6.dp, 3.dp))
    }
}
