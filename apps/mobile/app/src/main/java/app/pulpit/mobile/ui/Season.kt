package app.pulpit.mobile.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.input.pointer.*
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import kotlin.math.*

const val SEASON_CHANNEL = "ext.season"
internal enum class ParticleShape { SNOW, LEAF, PETAL, HEART }
internal enum class BurstShape { FLAKE, EMBER, EGG, HEART }
internal class AmbientLook(
    val shape: ParticleShape, val colors: List<Color>, val sizeDp: ClosedFloatingPointRange<Float>,
    val share: Float, val spinDps: Float, val rise: Boolean,
)

private fun rgb(v: Long) = Color(0xFF000000 or v)
private val EASTER_COLORS = listOf(rgb(0xF7C6D9), rgb(0xFFF3B0), rgb(0xCDE8B5), rgb(0xC9D8F5), rgb(0xE2D1F7))

enum class Season(
    val wire: String, val accent: Color, internal val ambient: AmbientLook,
    internal val burst: BurstShape, internal val burstColors: List<Color>,
) {
    CHRISTMAS("christmas", rgb(0x3FB56B), AmbientLook(ParticleShape.SNOW, listOf(Color.White), 1.2f..3.4f, 1f, 0f, false), BurstShape.FLAKE, listOf(Color.White)),
    HALLOWEEN("halloween", rgb(0xF0882A), AmbientLook(ParticleShape.LEAF, listOf(rgb(0xF08A24), rgb(0xD9692A), rgb(0xA8552A), rgb(0xE3B04B)), 3.5f..6f, 0.55f, 120f, false), BurstShape.EMBER, listOf(rgb(0xFF9A3C), rgb(0xB57CFF), rgb(0xFFD36E))),
    EASTER("easter", rgb(0xB18BE8), AmbientLook(ParticleShape.PETAL, EASTER_COLORS, 2.5f..4.5f, 0.7f, 80f, false), BurstShape.EGG, EASTER_COLORS),
    VALENTINES("valentines", rgb(0xE2679F), AmbientLook(ParticleShape.HEART, listOf(rgb(0xF06292), rgb(0xEC407A), rgb(0xF8BBD0), rgb(0xE57399)), 4f..6.5f, 0.5f, 0f, true), BurstShape.HEART, listOf(rgb(0xF06292), rgb(0xFF8FB1), rgb(0xF8BBD0)));

    companion object { fun fromWire(name: String) = entries.firstOrNull { it.wire == name } }
}

fun seasonOf(values: Map<String, JsonElement>) = seasonOf(values[SEASON_CHANNEL])

/** Season from the season channel's live value; lets a screen observe that one channel instead of the whole value map. */
fun seasonOf(value: JsonElement?) = (value as? JsonPrimitive)?.takeIf { it.isString }?.content?.let(Season::fromWire)

internal data class Flake(
    val x: Float, val phase: Float, val speed: Float, val radiusDp: Float,
    val alpha: Float, val swayDp: Float, val swayHz: Float, val color: Int = 0, val spinDps: Float = 0f,
)

internal fun makeFlakes(count: Int, seed: Long = 1224L, look: AmbientLook = Season.CHRISTMAS.ambient): List<Flake> {
    val r = java.util.Random(seed)
    val span = look.sizeDp.endInclusive - look.sizeDp.start
    return List(maxOf(1, Math.round(count * look.share))) {
        Flake(
            r.nextFloat(), r.nextFloat(), 0.05f + r.nextFloat() * 0.06f, look.sizeDp.start + r.nextFloat() * span,
            0.35f + r.nextFloat() * 0.5f, 6f + r.nextFloat() * 18f, 0.08f + r.nextFloat() * 0.12f,
            r.nextInt(look.colors.size), (if (r.nextBoolean()) 1f else -1f) * look.spinDps * (0.5f + r.nextFloat() * 0.5f),
        )
    }
}

internal fun flakeY(f: Flake, tSec: Float) = ((f.phase + f.speed * tSec) % 1f).let { if (it < 0f) it + 1f else it }
internal const val BURST_MS = 700L
internal const val BURST_PARTICLES = 8
internal fun burstProgress(startNanos: Long, nowNanos: Long) = ((nowNanos - startNanos) / 1_000_000f / BURST_MS).coerceIn(0f, 1f)
internal class Burst(val at: Offset, val startNanos: Long)

private class BurstState {
    val bursts = mutableStateListOf<Burst>()
    var now by mutableLongStateOf(0L)
}

@Composable
fun SeasonLayer(season: Season?, modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val state = remember { BurstState() }
    val watch = if (season != null) Modifier.pointerInput(Unit) {
        awaitPointerEventScope {
            while (true) for (c in awaitPointerEvent(PointerEventPass.Initial).changes) if (c.changedToDown()) {
                if (state.bursts.size >= 6) state.bursts.removeAt(0)
                state.bursts.add(Burst(c.position, state.now))
            }
        }
    } else Modifier
    Box(modifier.then(watch)) {
        content()
        if (season != null) SeasonOverlay(state, season)
    }
}

@Composable
private fun SeasonOverlay(state: BurstState, season: Season) {
    val flakes = remember(season) { makeFlakes(34, look = season.ambient) }
    var origin by remember { mutableLongStateOf(0L) }
    LaunchedEffect(Unit) {
        origin = withFrameNanos { it }; state.now = origin
        while (true) {
            val t = withFrameNanos { it }
            if (t - state.now < 33_000_000L) continue
            state.now = t
            if (state.bursts.isNotEmpty()) state.bursts.removeAll { burstProgress(it.startNanos, t) >= 1f }
        }
    }
    DisposableEffect(Unit) { onDispose { state.bursts.clear() } }
    Canvas(Modifier.fillMaxSize()) {
        val now = state.now
        drawAmbient(season.ambient, flakes, (now - origin) / 1_000_000_000f)
        for (b in state.bursts) drawBurst(season, b, burstProgress(b.startNanos, now))
    }
}

private fun unitPath(block: Path.() -> Unit) = lazy { Path().apply { block(); close() } }
private val leafPath by unitPath { moveTo(0f, -1f); cubicTo(0.8f, -0.5f, 0.8f, 0.5f, 0f, 1f); cubicTo(-0.8f, 0.5f, -0.8f, -0.5f, 0f, -1f) }
private val petalPath by unitPath { moveTo(0f, -1f); cubicTo(0.7f, -0.3f, 0.8f, 0.9f, 0f, 0.9f); cubicTo(-0.8f, 0.9f, -0.7f, -0.3f, 0f, -1f) }
private val heartPath by unitPath { moveTo(0f, 0.9f); cubicTo(-1.5f, -0.1f, -0.9f, -1.2f, 0f, -0.45f); cubicTo(0.9f, -1.2f, 1.5f, -0.1f, 0f, 0.9f) }

private fun DrawScope.drawUnit(path: Path, c: Offset, r: Float, deg: Float, color: Color) =
    withTransform({ translate(c.x, c.y); rotate(deg, Offset.Zero); scale(r, r, Offset.Zero) }) { drawPath(path, color) }

private fun DrawScope.drawAmbient(look: AmbientLook, flakes: List<Flake>, tSec: Float) {
    for (f in flakes) {
        val r = f.radiusDp * density; val fy = flakeY(f, tSec)
        val y = (if (look.rise) 1f - fy else fy) * (size.height + 4 * r) - 2 * r
        val sway = sin(2 * PI * f.swayHz * tSec + f.phase * 6.28).toFloat() * f.swayDp * density
        val c = Offset(f.x * size.width + sway, y)
        val col = look.colors[f.color % look.colors.size].copy(alpha = f.alpha * 0.8f)
        val spin = (f.spinDps * tSec + f.phase * 360f) % 360f
        when (look.shape) {
            ParticleShape.SNOW -> drawCircle(col, r, c)
            ParticleShape.LEAF -> drawUnit(leafPath, c, r, spin, col)
            ParticleShape.PETAL -> drawUnit(petalPath, c, r, spin, col)
            ParticleShape.HEART -> drawUnit(heartPath, c, r, sway / density * 0.6f, col)
        }
    }
}

private fun DrawScope.drawBurst(season: Season, b: Burst, p: Float) {
    if (p >= 1f) return
    val dist = (14f + 34f * (1f - (1f - p) * (1f - p))) * density
    val arm = (3.5f + 2f * (1f - p)) * density
    val alpha = 1f - p
    for (i in 0 until BURST_PARTICLES) {
        val a = (i.toFloat() / BURST_PARTICLES) * 2 * PI.toFloat() + p * 1.2f
        val c = Offset(b.at.x + cos(a) * dist, b.at.y + sin(a) * dist)
        val col = season.burstColors[i % season.burstColors.size].copy(alpha = alpha)
        when (season.burst) {
            BurstShape.FLAKE -> repeat(3) { k ->
                val ka = a + k * (PI.toFloat() / 3f); val dx = cos(ka) * arm; val dy = sin(ka) * arm
                drawLine(col, Offset(c.x - dx, c.y - dy), Offset(c.x + dx, c.y + dy), 1.4f * density, StrokeCap.Round)
            }
            BurstShape.EMBER -> { drawCircle(col.copy(alpha = alpha * 0.3f), 5f * density, c); drawCircle(col, 2.2f * density, c) }
            BurstShape.EGG -> { val ew = 4f * density; val eh = 5.5f * density; drawOval(col, Offset(c.x - ew, c.y - eh), Size(2 * ew, 2 * eh)) }
            BurstShape.HEART -> drawUnit(heartPath, c, arm * 1.3f, 0f, col)
        }
    }
}
