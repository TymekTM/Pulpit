package app.pulpit.mobile.ui

import androidx.compose.ui.geometry.*
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.*
import androidx.compose.ui.graphics.vector.PathParser

// -- CSS animation engine ---------------------------------------------------

internal fun cubicBezier(x1: Float, y1: Float, x2: Float, y2: Float): (Float) -> Float {
    fun bez(t: Float, a: Float, b: Float) = (1f - t).let { u -> 3f * u * u * t * a + 3f * u * t * t * b + t * t * t }
    return { x ->
        when {
            x <= 0f -> 0f
            x >= 1f -> 1f
            else -> {
                var lo = 0f; var hi = 1f
                repeat(22) { val m = (lo + hi) / 2f; if (bez(m, x1, x2) < x) lo = m else hi = m }
                bez((lo + hi) / 2f, y1, y2)
            }
        }
    }
}

internal val EaseInOut = cubicBezier(0.42f, 0f, 0.58f, 1f)
internal val EaseIn = cubicBezier(0.42f, 0f, 1f, 1f)
internal val EaseOut = cubicBezier(0f, 0f, 0.58f, 1f)
internal val Ease = cubicBezier(0.25f, 0.1f, 0.25f, 1f)
internal val Linear: (Float) -> Float = { it }
private val PopEase = cubicBezier(0.2f, 0.9f, 0.3f, 1.3f)

private fun lerpF(a: Float, b: Float, k: Float) = a + (b - a) * k
private fun ramp(a: Float, b: Float, p: Float, ease: (Float) -> Float = EaseInOut) = lerpF(a, b, ease(p))
private fun k3(m: Float, a: Float, b: Float, c: Float, p: Float, ease: (Float) -> Float = EaseInOut) =
    if (p <= m) lerpF(a, b, ease(p / m)) else lerpF(b, c, ease((p - m) / (1f - m)))
private fun pulse(a: Float, b: Float, p: Float, ease: (Float) -> Float = EaseInOut) = k3(0.5f, a, b, a, p, ease)

internal class Track(private val stops: FloatArray, private val values: FloatArray) {
    fun at(p: Float, ease: (Float) -> Float): Float {
        if (p <= stops[0]) return values[0]
        for (i in 1 until stops.size) {
            if (p <= stops[i]) {
                val span = stops[i] - stops[i - 1]
                return lerpF(values[i - 1], values[i], if (span <= 0f) 1f else ease((p - stops[i - 1]) / span))
            }
        }
        return values.last()
    }
}

internal fun track(vararg sv: Float) = Track(FloatArray(sv.size / 2) { sv[it * 2] }, FloatArray(sv.size / 2) { sv[it * 2 + 1] })

internal fun cssProgress(tMs: Long, durMs: Int, delayMs: Int = 0, alternate: Boolean = false, reverse: Boolean = false): Float {
    val local = tMs - delayMs
    if (local < 0) return if (reverse) 1f else 0f
    var p = (local % durMs).toFloat() / durMs
    if (alternate && (local / durMs) % 2L == 1L) p = 1f - p
    return if (reverse) 1f - p else p
}

// -- Species palettes & geometry --------------------------------------------

internal class PetPalette(val shade: Color, val light: Color, val stroke: Color, val belly: Color)
private class SpeciesSpec(
    val pal: PetPalette, val acc: List<Color>, val belly: FloatArray, val hi: FloatArray,
    val shadowRx: FloatArray, val mouthY: Float = 0f, val bodyKey: String = "round",
)

private fun c(hex: Long) = Color(0xFF000000L or hex)
private fun spSpec(
    s: Long, l: Long, st: Long, b: Long, a0: Long, a1: Long, a2: Long,
    by: Float, brx: Float, bry: Float, hx: Float, hy: Float, s0: Float, s1: Float,
    mouthY: Float = 0f, bodyKey: String = "round",
) = SpeciesSpec(PetPalette(c(s), c(l), c(st), c(b)), listOf(c(a0), c(a1), c(a2)), floatArrayOf(0f, by, brx, bry), floatArrayOf(hx, hy), floatArrayOf(s0, s1), mouthY, bodyKey)

private val SPECIES = mapOf(
    "blob" to spSpec(0x16A085, 0x1ABC9C, 0x0E7A65, 0xDFF6F0, 0x1ABC9C, 0x16A085, 0x12806B, -20f, 27f, 12.5f, -27f, -68f, 50f, 66f),
    "cat" to spSpec(0x7189A2, 0x8FA6BD, 0x4F667D, 0xEFE0C4, 0x8FA6BD, 0x6F89A3, 0x52697F, -20f, 26f, 12f, -27f, -68f, 50f, 66f, mouthY = 2f),
    "frog" to spSpec(0x5F9732, 0x7CB342, 0x3F6F22, 0xF6F0A8, 0x7CB342, 0x5F9732, 0x456F25, -21f, 34f, 14f, -30f, -56f, 58f, 76f, mouthY = -2f, bodyKey = "frog"),
    "chick" to spSpec(0xE9B937, 0xF7D154, 0xB88A14, 0xFFF4C2, 0xF39C12, 0xD68910, 0xA8680A, -22f, 26f, 14f, -26f, -68f, 48f, 63f, bodyKey = "chick"),
    "axolotl" to spSpec(0xDD7D9B, 0xF19BB4, 0xB6527A, 0xE9DFFA, 0xE06A92, 0xC24F78, 0x963A5A, -20f, 30f, 12.5f, -28f, -60f, 54f, 70f, bodyKey = "axolotl"),
)

private fun specOf(sp: String) = SPECIES[sp] ?: SPECIES.getValue("blob")
internal fun petPalette(species: String) = specOf(species).pal
internal fun petAccent(species: String) = specOf(species).acc

private val Ink = c(0x22313A); private val Blush = c(0xFF8FA3); private val Drop = c(0x8FD8F5)

// -- SVG path data (verbatim from TamagotchiSprite.vue) ---------------------

internal object PetPaths {
    val map = linkedMapOf(
        "egg" to "M0,-150 C36,-150 60,-96 60,-58 C60,-22 34,-2 0,-2 C-34,-2 -60,-22 -60,-58 C-60,-96 -36,-150 0,-150 Z",
        "hole" to "M-32,-84 L-23,-95 L-11,-83 L0,-97 L11,-83 L23,-95 L32,-84 L28,-72 Q0,-60 -28,-72 Z",
        "cr0" to "M-32,-84 L-40,-76 L-35,-68 L-44,-58", "cr1" to "M32,-84 L41,-78 L36,-70",
        "cr2" to "M0,-97 L5,-108 L-2,-116 L4,-127", "cr3" to "M-23,-95 L-27,-104", "cr4" to "M-18,-40 L-11,-49 L-16,-56",
        "ghost" to "M-47,-40 C-47,-70 -27,-84 0,-84 C27,-84 47,-70 47,-40 L47,-10 Q31.3,4 15.7,-10 Q0,4 -15.7,-10 Q-31.3,4 -47,-10 Z",
        "xL" to "M-22,-59 L-12,-49 M-12,-59 L-22,-49", "xR" to "M12,-59 L22,-49 M22,-59 L12,-49",
        "pooTip" to "M-2.4,-19 Q-1.5,-26 3.2,-24.5 Q0.4,-22.6 1.8,-19.4 Z",
        "pooShine" to "M-8,-7.5 Q-6.4,-10 -3.8,-10.2", "pooSmile" to "M-1.8,-2.4 Q0,-1 1.8,-2.4",
        "round" to "M-47,-40 C-47,-70 -27,-84 0,-84 C27,-84 47,-70 47,-40 C47,-14 40,-4 23,-4 L-23,-4 C-40,-4 -47,-14 -47,-40 Z",
        "frog" to "M-52,-30 C-52,-56 -34,-70 0,-70 C34,-70 52,-56 52,-30 C52,-12 44,-4 26,-4 L-26,-4 C-44,-4 -52,-12 -52,-30 Z",
        "chick" to "M-44,-42 C-44,-70 -26,-84 0,-84 C26,-84 44,-70 44,-42 C44,-16 31,-4 0,-4 C-31,-4 -44,-16 -44,-42 Z",
        "axolotl" to "M-48,-34 C-48,-60 -31,-74 0,-74 C31,-74 48,-60 48,-34 C48,-14 40,-4 23,-4 L-23,-4 C-40,-4 -48,-14 -48,-34 Z",
        "spStem" to "M0,-82 C0,-88 1,-92 3,-95", "spLeaf" to "M3,-95 C0,-103 8,-108 14,-105 C14,-98 9,-93 3,-95 Z",
        "spVein" to "M5,-97 Q8.5,-100 11.5,-102", "cTail" to "M36,-12 C58,-10 64,-30 57,-50", "cTip" to "M60,-43 Q58.6,-46.6 57,-50",
        "cEarL" to "M-45,-56 L-39,-103 Q-38,-105.5 -35.5,-104 L-9,-79 Z", "cEarLI" to "M-38,-71 L-36,-93 L-21,-79 Z",
        "cEarR" to "M45,-56 L39,-103 Q38,-105.5 35.5,-104 L9,-79 Z", "cEarRI" to "M38,-71 L36,-93 L21,-79 Z",
        "cRuff" to "M-26,-38 C-31,-28 -23,-17 -15,-23 C-13,-14 -3,-12 0,-21 C3,-12 13,-14 15,-23 C23,-17 31,-28 26,-38 Q0,-30 -26,-38 Z",
        "cNose" to "M-3.8,-48.6 H3.8 L0,-44.6 Z", "cW0" to "M-23,-44 L-53,-48", "cW1" to "M-23,-38 L-52,-34",
        "cW2" to "M23,-44 L53,-48", "cW3" to "M23,-38 L52,-34", "chCurl" to "M0,-83 C-2,-93 9,-97 10,-90 C11,-85 5,-85 5,-89",
        "chFoot" to "M-10,0.5 Q-10,-6 -5,-6.5 Q0,-7.5 5,-6.5 Q10,-6 10,0.5 Q7,2.5 3.5,0.5 Q0,3 -3.5,0.5 Q-7,2.5 -10,0.5 Z",
        "chWing" to "M-40,-56 C-52,-54 -58,-38 -52,-26 C-48,-20 -40,-24 -37,-30 C-33,-40 -34,-52 -40,-56 Z",
        "chPatch" to "M-45,-47 C-50,-42 -51,-34 -47,-30 C-43,-33 -42,-42 -45,-47 Z",
        "bkTop" to "M-6.5,-47 Q0,-52.5 6.5,-47 Q3,-44 0,-44 Q-3,-44 -6.5,-47 Z",
        "bkBot" to "M-4.6,-42.6 Q0,-41.6 4.6,-42.6 Q3.4,-37.4 0,-37.4 Q-3.4,-37.4 -4.6,-42.6 Z",
        "bkShut" to "M-6.5,-47 Q0,-52.5 6.5,-47 Q4.5,-41.5 0,-40.5 Q-4.5,-41.5 -6.5,-47 Z",
        "axTail" to "M32,-8 C48,-4 60,-12 59,-26 C58,-33 50,-26 32,-22 Z", "axRib" to "M38,-14 C46,-12 53,-16 55,-23",
        "slL" to "M-23,-54 Q-17,-48.5 -11,-54", "slR" to "M11,-54 Q17,-48.5 23,-54",
        "hpL" to "M-23,-52 Q-17,-61 -11,-52", "hpR" to "M11,-52 Q17,-61 23,-52",
        "sdBL" to "M-25,-61 L-12,-65", "sdBR" to "M12,-65 L25,-61",
        "huL" to "M-22.2,-57 A6,6 0 1 0 -11.8,-57 Z", "huR" to "M11.8,-57 A6,6 0 1 0 22.2,-57 Z",
        "huBL" to "M-24,-62 L-12,-65.5", "huBR" to "M12,-65.5 L24,-62",
        "syL" to "M-22,-54 A5,5 0 0 0 -12,-54 Z", "syR" to "M12,-54 A5,5 0 0 0 22,-54 Z",
        "syLL" to "M-23.5,-54 H-10.5", "syLR" to "M10.5,-54 H23.5", "dtL" to "M-23,-54 H-11", "dtR" to "M11,-54 H23",
        "spiral" to "M0,0 A1.5,1.5 0 0 1 3,0 A3,3 0 0 1 -3,0 A4.5,4.5 0 0 1 6,0 A6,6 0 0 1 -6,0",
        "f_dead" to "M-14,-41 H14", "f_happy" to "M-19,-46 Q0,-26 19,-46 Z", "f_sad" to "M-22,-39 Q0,-48 22,-39",
        "f_sleepy" to "M-20,-43 Q0,-39.5 20,-43", "f_dirty" to "M-20,-42 q5,-4 10,0 t10,0 t10,0 t10,0",
        "f_sick" to "M-17,-42 q4.25,-3.5 8.5,0 t8.5,0 t8.5,0 t8.5,0", "f_neutral" to "M-27,-45 Q0,-36 27,-45",
        "m_dead" to "M-6,-41 H6", "axHap" to "M-14,-47 Q0,-28 14,-47 Z", "mHap" to "M-9,-46 Q0,-32 9,-46 Z",
        "m_sad" to "M-7,-39 Q0,-46 7,-39", "axSlp" to "M-9,-44 Q0,-39.5 9,-44", "m_dirty" to "M-9,-42 q3,-3 6,0 t6,0 t6,0",
        "m_sick" to "M-7,-42 q2.3,-3 4.6,0 t4.6,0 t4.6,0", "axNeu" to "M-15,-46 Q0,-33 15,-46",
        "cNeu" to "M-8.5,-42 Q-4.2,-37.5 0,-42.5 Q4.2,-37.5 8.5,-42", "m_neutral" to "M-6,-43 Q0,-38 6,-43",
        "drop" to "M0,0 C0,0 -3.6,5 -3.6,7.6 A3.6,3.6 0 0 0 3.6,7.6 C3.6,5 0,0 0,0 Z",
        "rumble" to "M-10,-20 q2.5,-3.5 5,0 t5,0 t5,0 t5,0", "stink" to "M0,0 q-4,-4 0,-8 t0,-8",
        "heart" to "M0,5 C-10,-1 -8,-9 -4,-9 C-2,-9 0,-7 0,-6 C0,-7 2,-9 4,-9 C8,-9 10,-1 0,5 Z", "z" to "M-4,-4 H4 L-4,4 H4",
    )
    val all: List<String> get() = map.values.toList()
}

private val pathCache = HashMap<String, Path>()
private fun svg(k: String) = pathCache.getOrPut(k) { PathParser().parsePathString(PetPaths.map.getValue(k)).toPath() }

// -- Drawing primitives -----------------------------------------------------

private fun DrawScope.fill(k: String, color: Color, alpha: Float = 1f) = drawPath(svg(k), color, alpha.coerceIn(0f, 1f))
private fun DrawScope.line(k: String, color: Color, w: Float, alpha: Float = 1f) =
    drawPath(svg(k), color, alpha.coerceIn(0f, 1f), style = roundStroke(w))
private fun DrawScope.line2(a: String, b: String, color: Color, w: Float) { line(a, color, w); line(b, color, w) }
private fun DrawScope.fill2(a: String, b: String, color: Color) { fill(a, color); fill(b, color) }
private fun DrawScope.shape(k: String, f: Color, st: Color, w: Float) { fill(k, f); line(k, st, w) }
private fun DrawScope.oval(cx: Float, cy: Float, rx: Float, ry: Float, col: Color, a: Float = 1f) =
    drawOval(col, Offset(cx - rx, cy - ry), Size(rx * 2f, ry * 2f), a.coerceIn(0f, 1f))
private fun DrawScope.ovalShape(cx: Float, cy: Float, rx: Float, ry: Float, f: Color, st: Color, w: Float) {
    oval(cx, cy, rx, ry, f); drawOval(st, Offset(cx - rx, cy - ry), Size(rx * 2f, ry * 2f), style = roundStroke(w))
}
private fun DrawScope.dot(cx: Float, cy: Float, r: Float, col: Color) = drawCircle(col, r, Offset(cx, cy))
private fun DrawScope.limb(cx: Float, cy: Float, rx: Float, ry: Float, pal: PetPalette, sw: Float) =
    ovalShape(cx, cy, rx, ry, pal.shade, pal.stroke, sw)
private inline fun mirror(block: (Int) -> Unit) { block(-1); block(1) }

private fun DrawScope.xf(
    tx: Float = 0f, ty: Float = 0f, rot: Float = 0f, sx: Float = 1f, sy: Float = sx, ox: Float = 0f, oy: Float = 0f,
    block: DrawScope.() -> Unit,
) = withTransform(
    {
        if (ox != 0f || oy != 0f || tx != 0f || ty != 0f) translate(ox + tx, oy + ty)
        if (rot != 0f) rotate(rot, Offset.Zero)
        if (sx != 1f || sy != 1f) scale(sx, sy, Offset.Zero)
        if (ox != 0f || oy != 0f) translate(-ox, -oy)
    },
    block,
)

private val layerPaint = Paint()

/**
 * Bounds for the sprite's offscreen alpha layers. `Canvas.saveLayer(bounds, paint)` reads
 * [bounds] in the *current local* space, and every layer (`enter`, the ghost body, the
 * face fade) is opened inside `xf(100f, 172f)`: local (0, 0) is the pet's ground point,
 * not a viewport corner, so the sprite straddles x = 0 and extends into negative y. A
 * viewport-space rect clips the body and head.
 *
 * Traced worst case in that frame for a 1.5x adult mid play-bounce (pose scale 1.07/1.06,
 * a 7 degree lean, 12 units of lift, with part rotations and stroke widths): the cat tail
 * reaches |x| = 117 and the chick wing 114; the stink curls, cat ears and blob sprout
 * bottom out at y = -187; the feet reach y = 7. The unscaled egg (y = -149) and ghost
 * (y = -135) sit well inside. At 260x220 this is 11x smaller than the former -400..400
 * square, which was sized for the whole viewport.
 */
internal val PetLayerBounds = Rect(-130f, -200f, 130f, 20f)

/**
 * Round-capped strokes keyed by width. The sprite strokes dozens of paths per frame and
 * every `Stroke(...)` builds a fresh Paint, which the draw call then boxes; reusing one
 * boxed instance per width keeps the frame loop free of those allocations once warm.
 * Drawing is single-threaded, so there is nothing to lock.
 */
internal object RoundStrokes {
    private var widths = FloatArray(16)
    private var strokes = arrayOfNulls<DrawStyle>(16)
    private var size = 0

    fun of(width: Float): DrawStyle {
        for (i in 0 until size) if (widths[i] == width) return strokes[i]!!
        if (size == strokes.size) { widths = widths.copyOf(size * 2); strokes = strokes.copyOf(size * 2) }
        val stroke: DrawStyle = Stroke(width, cap = StrokeCap.Round, join = StrokeJoin.Round)
        widths[size] = width; strokes[size] = stroke; size++
        return stroke
    }
}

private fun roundStroke(w: Float) = RoundStrokes.of(w)
private fun DrawScope.group(alpha: Float, block: DrawScope.() -> Unit) {
    if (alpha >= 0.999f) block() else if (alpha > 0.001f) {
        layerPaint.alpha = alpha; drawContext.canvas.saveLayer(PetLayerBounds, layerPaint); block(); drawContext.canvas.restore()
    }
}

// -- Multi-stop keyframes (2/3-stop animations use ramp/pulse/k3) -----------

private val MUNCH_Y = track(0f, 0f, 0.25f, 0.5f, 0.5f, 1f, 0.75f, 0.5f, 1f, 0f)
private val MUNCH_R = track(0f, 0f, 0.25f, -1.5f, 0.5f, 0f, 0.75f, 1.5f, 1f, 0f)
private val MUNCH_SX = track(0f, 1f, 0.25f, 1.02f, 0.5f, 1.03f, 0.75f, 1.02f, 1f, 1f)
private val MUNCH_SY = track(0f, 1f, 0.25f, 0.97f, 0.5f, 0.95f, 0.75f, 0.97f, 1f, 1f)
private val BOUNCE_R = track(0f, 0f, 0.25f, -7f, 0.5f, 0f, 0.75f, 7f, 1f, 0f)
private val EGG_WOB = track(0f, 0f, 0.62f, 0f, 0.68f, -4f, 0.74f, 3.5f, 0.8f, -2.5f, 0.86f, 1.5f, 0.92f, 0f, 1f, 0f)
private val HATCH_WOB = track(0f, 0f, 0.15f, -8f, 0.3f, 7f, 0.45f, -5f, 0.6f, 4f, 0.75f, -1.5f, 1f, 0f)
private val BLINK = track(0f, 1f, 0.9f, 1f, 0.94f, 0.1f, 0.97f, 1f, 1f, 1f)
private val LID = track(0f, 0f, 0.9f, 0f, 0.94f, 1f, 0.97f, 0f, 1f, 0f)
private val TEAR_TY = track(0f, 0f, 0.15f, 0f, 0.25f, 0f, 0.8f, 14f, 1f, 18f)
private val TEAR_S = track(0f, 0.6f, 0.15f, 0.6f, 0.25f, 1f, 1f, 1f)
private val TEAR_A = track(0f, 0f, 0.15f, 0f, 0.25f, 1f, 0.8f, 1f, 1f, 0f)
private val EAR_L = track(0f, 0f, 0.9f, 0f, 0.93f, -8f, 0.96f, 2f, 1f, 0f)
private val EAR_R = track(0f, 0f, 0.88f, 0f, 0.91f, 8f, 0.95f, -2f, 1f, 0f)

// -- Sprite rendering -------------------------------------------------------

internal class PetClock(val t: Long, val enter: Long, val face: Long)
private val OWN_BRANCHES = setOf("egg", "hatching", "dead")
internal fun petSpriteBranch(stage: String) = if (stage in OWN_BRANCHES) stage else "creature"
internal fun petStrokeWidth(stage: String) = when (stage) { "adult" -> 1.9f; "dead" -> 2.2f; else -> 2.6f }
internal fun petCreatureScale(stage: String) = if (stage == "adult") 1.5f else 1.1f

internal fun DrawScope.drawPetSprite(pet: PetState, clock: PetClock) = when (petSpriteBranch(pet.stage)) {
    "egg" -> drawEgg(false, pet.species, clock)
    "hatching" -> drawEgg(true, pet.species, clock)
    "dead" -> drawGhost(pet.species, clock)
    else -> drawCreature(pet, clock)
}

private fun DrawScope.enter(ms: Long, block: DrawScope.() -> Unit) {
    if (ms >= 500) return block()
    val p = ms.coerceAtLeast(0) / 500f
    xf(sx = k3(0.55f, 0.55f, 1.07f, 1f, p, PopEase)) { group(k3(0.55f, 0f, 1f, 1f, p, PopEase).coerceIn(0f, 1f), block) }
}

private val EGG_SPECKS = floatArrayOf(
    -22f, -102f, 3.4f, 0f, 16f, -122f, 2.6f, 1f, 30f, -88f, 3.8f, 0f, -38f, -68f, 3f, 1f, 4f, -78f, 2.2f, 0f,
    -12f, -46f, 3.6f, 0f, 30f, -44f, 2.8f, 1f, -32f, -30f, 2.4f, 1f, 12f, -20f, 2.2f, 0f, -4f, -132f, 1.8f, 1f,
)
private val HATCH_SPECKS = floatArrayOf(
    -22f, -110f, 3.2f, 0f, 22f, -120f, 2.4f, 1f, -40f, -60f, 3f, 1f, -14f, -44f, 3.4f, 0f,
    32f, -46f, 2.8f, 1f, -30f, -28f, 2.4f, 1f, 12f, -22f, 2.2f, 0f,
)

private fun DrawScope.drawEgg(hatching: Boolean, species: String, clock: PetClock) {
    val acc = petAccent(species); val sw = 2.6f; val crack = c(0x8A7D5C)
    xf(100f, 172f) {
        oval(0f, 2f, 50f, 7f, Color.Black, 0.3f)
        enter(clock.enter) {
            val wob = if (hatching) HATCH_WOB.at(cssProgress(clock.t, 800), EaseInOut) else EGG_WOB.at(cssProgress(clock.t, 4000), EaseInOut)
            xf(ox = 0f, oy = -2f, rot = wob) {
                shape("egg", c(0xE2D8BA), c(0xB0A37F), sw)
                xf(-4f, -3f, sx = 0.93f, sy = 0.96f) { fill("egg", c(0xF7F2E3)) }
                val sp = if (hatching) HATCH_SPECKS else EGG_SPECKS
                for (i in sp.indices step 4) dot(sp[i], sp[i + 1], sp[i + 2], acc[sp[i + 3].toInt()])
                if (hatching) {
                    xf(ox = -32f, oy = -112f, rot = 24f) { oval(-32f, -112f, 8f, 14f, Color.White, 0.5f) }
                    shape("hole", acc[2], crack, sw * 0.85f)
                    xf(ox = 0f, oy = -77f, sx = 1f, sy = BLINK.at(cssProgress(clock.t, 3200), EaseInOut)) {
                        mirror { s -> dot(s * 10f, -77f, 4.2f, c(0xFDFDF5)); dot(s * 9.4f, -76.4f, 2.2f, Ink) }
                    }
                    repeat(5) { line("cr$it", crack, sw * 0.85f) }
                } else xf(ox = -30f, oy = -100f, rot = 24f) { oval(-30f, -100f, 9f, 17f, Color.White, 0.55f) }
            }
        }
    }
}

private fun DrawScope.drawGhost(species: String, clock: PetClock) {
    val halo = if (species == "blob") c(0xE9D98A) else petAccent(species)[0]
    val sw = 2.2f; val shade = c(0x8E99A1); val stroke = c(0x6D7880); val ink = c(0x3A464E)
    val p = cssProgress(clock.t, 4000)
    xf(100f, 172f) {
        xf(ox = 0f, oy = 2f, sx = pulse(1f, 0.82f, p)) { oval(0f, 2f, 40f, 6f, Color.Black, pulse(0.18f, 0.1f, p)) }
        enter(clock.enter) {
            xf(ty = pulse(-12f, -22f, p) * 1.3f, sx = 1.3f) {
                val hp = cssProgress(clock.t, 3000, alternate = true)
                withTransform({ translate(0f, -96f); rotate(ramp(-5f, 5f, hp), Offset.Zero); translate(0f, ramp(0f, -1.5f, hp) + 96f) }) {
                    drawOval(halo, Offset(-16f, -100.6f), Size(32f, 9.2f), style = roundStroke(sw))
                }
                group(0.8f) {
                    mirror { m -> xf(ox = m * 46f, oy = -40f, rot = m * 32f) { ovalShape(m * 46f, -40f, 5.5f, 8.5f, shade, stroke, sw) } }
                    shape("ghost", shade, stroke, sw)
                    xf(-3f, -2f, sx = 0.94f, sy = 0.95f) { fill("ghost", c(0xC4CDD3)) }
                    xf(ox = -27f, oy = -68f, rot = -38f) { oval(-27f, -68f, 9f, 4.6f, Color.White, 0.3f) }
                }
                line2("xL", "xR", ink, sw); oval(0f, -41f, 3.2f, 3.9f, ink)
            }
        }
    }
}

private val POO_ORDER = intArrayOf(3, 2, 1)
private val POO_X = floatArrayOf(176f, 24f, 189f)
private val LIMBED = setOf("blob", "cat", "axolotl")
private val FROG_SPOTS = floatArrayOf(-38f, -44f, 5.5f, -27f, -55f, 4f, 38f, -50f, 6f, 31f, -37f, 3.6f)
private val CRUMB_COLORS = arrayOf(c(0xE8B36B), c(0xC98F45))
private val CRUMBS = floatArrayOf(-9f, -41f, 3f, -7f, 0f, 0f, 10f, -42f, 2.6f, 8f, 400f, 1f, 1f, -37f, 2.2f, 2f, 800f, 0f)
private val HEARTS = arrayOf(floatArrayOf(-38f, -78f, -4f, 0f), floatArrayOf(38f, -70f, 4f, 1100f))
private val ZZZ = floatArrayOf(1.7f, 0f, 1.3f, 1200f, 1f, 2400f) // (scale, delayMs) pairs
private val GILLS = floatArrayOf(37f, -63f, -56f, 42f, -52f, -4f, 41f, -41f, 42f)
private val STINKS = listOf(Triple(-30f, -80f, 0), Triple(-16f, -86f, 900), Triple(30f, -80f, 1700))

private fun DrawScope.drawCreature(pet: PetState, clock: PetClock) {
    val sp = pet.species; val spec = specOf(sp); val sw = petStrokeWidth(pet.stage)
    for (n in POO_ORDER) if (pet.poos >= n) {
        val p = cssProgress(clock.t, 2600, delayMs = -900 * n); val sc = if (n == 3) 0.82f else 1f
        xf(POO_X[n - 1], 173f, sx = sc * pulse(1f, 1.03f, p), sy = sc * pulse(1f, 0.95f, p)) {
            val dk = c(0x6E5636); val lt = c(0x8B6F47)
            oval(0f, -4.5f, 11.5f, 5.2f, dk); oval(0f, -5.6f, 10.3f, 4.4f, lt)
            oval(0f, -11f, 8.4f, 4.4f, dk); oval(-0.3f, -12f, 7.4f, 3.7f, lt)
            oval(0f, -16.5f, 5.6f, 3.4f, dk); oval(-0.2f, -17.4f, 4.7f, 2.8f, lt)
            shape("pooTip", lt, dk, 1f); line("pooShine", c(0xC9A97A), 1.4f, 0.75f)
            mirror { s -> dot(s * 3.8f, -4.6f, 1.2f, Ink) }; line("pooSmile", Ink, 1f)
        }
    }
    xf(100f, 172f) {
        val rx = spec.shadowRx[if (pet.stage == "adult") 1 else 0]
        if (pet.activity == "play") {
            val q = (cssProgress(clock.t, 1100) * 2f) % 1f
            xf(ox = 0f, oy = 2f, sx = pulse(1f, 0.8f, q)) { oval(0f, 2f, rx, 7f, Color.Black, pulse(0.3f, 0.18f, q)) }
        } else oval(0f, 2f, rx, 7f, Color.Black, 0.3f)
        enter(clock.enter) {
            xf(sx = petCreatureScale(pet.stage)) {
                val t = clock.t
                val phase = cssProgress(t, when (pet.activity) { "eat" -> 600; "play" -> 1100; "pet" -> 1800; "sleep" -> 3600; else -> 3000 })
                var ty = 0f; var rot = 0f; var sx = 1f; var sy = 1f
                when (pet.activity) {
                    "eat" -> { ty = MUNCH_Y.at(phase, EaseInOut); rot = MUNCH_R.at(phase, EaseInOut); sx = MUNCH_SX.at(phase, EaseInOut); sy = MUNCH_SY.at(phase, EaseInOut) }
                    "play" -> { val q = (phase * 2f) % 1f; ty = pulse(0f, -12f, q); rot = BOUNCE_R.at(phase, EaseInOut); sx = pulse(1.07f, 0.96f, q); sy = pulse(0.9f, 1.06f, q) }
                    "pet" -> { rot = pulse(-2.5f, 2.5f, phase); sx = pulse(1.02f, 0.99f, phase); sy = pulse(0.98f, 1.02f, phase) }
                    "sleep" -> { rot = -4f; sx = pulse(1.04f, 1.02f, phase); sy = pulse(0.93f, 0.96f, phase) }
                    else -> { ty = pulse(0f, -3f, phase); sx = pulse(1f, 0.985f, phase); sy = pulse(1f, 1.025f, phase) }
                }
                xf(ty = ty, rot = rot, sx = sx, sy = sy) { drawCreatureParts(pet, spec, sw, clock) }
            }
        }
    }
}

private fun DrawScope.drawCreatureParts(pet: PetState, spec: SpeciesSpec, sw: Float, clock: PetClock) {
    val sp = pet.species; val adult = pet.stage == "adult"; val mood = pet.mood; val act = pet.activity; val t = clock.t; val pal = spec.pal
    val tailMs = when (act) { "play" -> 500; "pet" -> 900; "sleep" -> 6000; else -> 2600 }
    val sproutRot = ramp(-4f, 5f, cssProgress(t, 3400, alternate = true))
    val tailRot = ramp(-7f, 8f, cssProgress(t, tailMs, alternate = true))

    if (sp == "blob" && adult) xf(ox = 0f, oy = -84f, rot = sproutRot) {
        line("spStem", c(0x0E7A65), sw); shape("spLeaf", c(0x86E0A0), c(0x0E7A65), sw); line("spVein", c(0x3FAE6A), sw * 0.5f)
    }
    when (sp) {
        "cat" -> {
            xf(ox = 36f, oy = -12f, rot = tailRot) { line("cTail", pal.stroke, 11f); line("cTail", pal.shade, 6.6f); line("cTip", c(0xF6EAD7), 6.6f) }
            val earIn = c(0xF4B6C2)
            xf(ox = -27f, oy = -76f, rot = EAR_L.at(cssProgress(t, 7000), EaseInOut)) { shape("cEarL", pal.shade, pal.stroke, sw); shape("cEarLI", earIn, earIn, 3f) }
            xf(ox = 27f, oy = -76f, rot = EAR_R.at(cssProgress(t, 5500, delayMs = 1200), EaseInOut)) { shape("cEarR", pal.shade, pal.stroke, sw); shape("cEarRI", earIn, earIn, 3f) }
        }
        "frog" -> mirror { s -> limb(s * 40f, -16f, 15f, 12f, pal, sw); limb(s * 32f, -3f, 15f, 4.4f, pal, sw) }
        "chick" -> {
            if (adult) xf(ox = 0f, oy = -84f, rot = sproutRot) { line("chCurl", c(0xD9A521), 3.4f) }
            mirror { s -> xf(s * 17f, -1f) { shape("chFoot", c(0xF39C12), c(0xC97A06), sw) } }
        }
        "axolotl" -> {
            val gSh = c(0xE06A92); val gSt = c(0xB6527A); val gHi = c(0xF6A0BD)
            if (adult) xf(ox = 32f, oy = -14f, rot = tailRot) { shape("axTail", gSh, gSt, sw); line("axRib", gHi, 3f) }
            val gMs = when (act) { "play" -> 600; "pet" -> 1200; "sleep" -> 5000; else -> 2400 }
            for (i in 0..2) mirror { s ->
                val p = cssProgress(t, gMs, delayMs = -500 * i - (if (s < 0) 800 else 0), alternate = true)
                xf(s * GILLS[i * 3], GILLS[i * 3 + 1], sx = s.toFloat(), sy = 1f) {
                    xf(rot = GILLS[i * 3 + 2] + ramp(-9f, 9f, p), sx = ramp(1f, 1.1f, p), sy = ramp(1f, 1.14f, p)) {
                        ovalShape(11f, 0f, 11.5f, 6f, gSh, gSt, sw); oval(11.5f, -0.6f, 6.5f, 2f, gHi)
                    }
                }
            }
        }
    }
    if (sp in LIMBED) mirror { s ->
        xf(ox = s * 46f, oy = -34f, rot = -s * 18f) { limb(s * 46f, -34f, 6f, 9.5f, pal, sw) }; limb(s * 21f, -3f, 11f, 4.2f, pal, sw)
    }

    shape(spec.bodyKey, pal.shade, pal.stroke, sw)
    xf(-3f, -2f, sx = 0.94f, sy = 0.95f) { fill(spec.bodyKey, pal.light) }
    oval(spec.belly[0], spec.belly[1], spec.belly[2], spec.belly[3], pal.belly)
    xf(ox = spec.hi[0], oy = spec.hi[1], rot = -38f) { oval(spec.hi[0], spec.hi[1], 9f, 4.6f, Color.White, 0.28f) }

    when (sp) {
        "cat" -> {
            if (adult) shape("cRuff", c(0xFFFAF0), c(0xE6D5B0), sw)
            mirror { s -> oval(s * 6.5f, -41f, 9f, 7.5f, c(0xF6EAD7)) }; shape("cNose", c(0xE88EA0), c(0xE88EA0), 2.4f)
        }
        "frog" -> {
            if (adult) {
                for (i in FROG_SPOTS.indices step 3) drawCircle(c(0x3F6F22), FROG_SPOTS[i + 2], Offset(FROG_SPOTS[i], FROG_SPOTS[i + 1]), 0.45f)
            }
            mirror { s ->
                limb(s * 15f, -6f, 9f, 5f, pal, sw)
                drawCircle(c(0x9CCC65), 13.5f, Offset(s * 18f, -76f))
                drawCircle(pal.stroke, 13.5f, Offset(s * 18f, -76f), style = roundStroke(sw))
                drawCircle(c(0xF4F8DA), 9.6f, Offset(s * 18f, -76f))
            }
        }
        "chick" -> mirror { s ->
            val wRot = when (act) {
                "play" -> ramp(0f, 34f, cssProgress(t, 340, alternate = true))
                "pet" -> ramp(0f, 34f, cssProgress(t, 500, alternate = true))
                "sleep" -> 0f; else -> pulse(0f, 4f, cssProgress(t, 4000))
            }
            xf(ox = s * 41f, oy = -54f, rot = if (s < 0) wRot else -wRot) {
                xf(sx = if (s < 0) 1f else -1f, sy = 1f) { shape("chWing", pal.shade, pal.stroke, sw); fill("chPatch", c(0xFFFBE6)) }
            }
        }
    }
    if ((sp == "chick" || sp == "axolotl") && mood != "sick" && mood != "dead") {
        mirror { s -> oval(s * (if (sp == "chick") 30f else 34f), -45f, 6.5f, 3.8f, Blush, if (sp == "axolotl") 0.55f else 0.75f) }
    }
    if (mood == "dirty") { val g = c(0x8B6F47); oval(-30f, -24f, 5f, 3.2f, g, 0.5f); oval(31f, -60f, 4f, 2.6f, g, 0.5f); oval(22f, -18f, 3f, 2f, g, 0.5f) }

    group(if (clock.face < 220) Ease(clock.face.coerceAtLeast(0) / 220f) else 1f) { drawFace(pet, spec, sw, t) }

    if (sp == "cat") repeat(4) { line("cW$it", c(0x33475B), 3f) }
    if (mood == "dirty") for ((x, y, d) in STINKS) {
        val p = cssProgress(t, 2600, delayMs = d)
        xf(x, y + ramp(4f, -6f, p)) { line("stink", c(0x8BC34A), sw * 0.85f, k3(0.3f, 0f, 0.9f, 0f, p)) }
    }
    if (act == "eat") {
        val cr = CRUMBS
        for (i in cr.indices step 6) {
            val p = cssProgress(t, 1200, delayMs = cr[i + 4].toInt())
            xf(cr[i] + k3(0.15f, 0f, cr[i + 3] * 0.4f, cr[i + 3], p, EaseIn), cr[i + 1] + k3(0.15f, 0f, -6f, 26f, p, EaseIn), sx = k3(0.15f, 0.3f, 1f, 0.8f, p, EaseIn)) {
                drawCircle(CRUMB_COLORS[cr[i + 5].toInt()], cr[i + 2], Offset.Zero, k3(0.15f, 0f, 1f, 0f, p, EaseIn).coerceIn(0f, 1f))
            }
        }
    }
    if (act == "pet") for (h in HEARTS) {
        val p = cssProgress(t, 2200, delayMs = h[3].toInt())
        xf(h[0] + k3(0.2f, 0f, 0f, h[2], p, EaseOut), h[1] + k3(0.2f, 0f, -4f, -24f, p, EaseOut), sx = k3(0.2f, 0.4f, 1f, 0.9f, p, EaseOut) * 0.85f) {
            fill("heart", c(0xFF6B8B), k3(0.2f, 0f, 1f, 0f, p, EaseOut))
        }
    }
    if (act == "sleep") for (i in ZZZ.indices step 2) {
        val sc = ZZZ[i]; val p = cssProgress(t, 3600, delayMs = ZZZ[i + 1].toInt())
        xf(28f + ramp(0f, 16f, p, EaseOut), -74f + ramp(0f, -28f, p, EaseOut), sx = sc * (0.6f + 0.4f * EaseOut(p))) {
            line("z", c(0xCFE8F7), sw * 0.8f, k3(0.15f, 0f, 1f, 0f, p, EaseOut))
        }
    }
}

private fun DrawScope.drawFace(pet: PetState, spec: SpeciesSpec, sw: Float, t: Long) {
    val sp = pet.species; val mood = pet.mood; val sleep = pet.activity == "sleep"; val pal = spec.pal
    val thin = sw * 0.7f; val blink = BLINK.at(cssProgress(t, 4800), EaseInOut); val eyesY = if (sp == "frog") -22f else 0f

    xf(0f, eyesY) {
        if (sp == "frog" && sleep && mood != "dead") mirror { s -> drawCircle(pal.shade, 12.6f, Offset(s * 18f, -54f)) }
        when {
            mood == "dead" -> line2("xL", "xR", Ink, sw)
            sleep -> line2("slL", "slR", Ink, sw)
            mood == "happy" -> line2("hpL", "hpR", Ink, sw)
            mood == "sad" -> {
                xf(ox = 0f, oy = -54f, sx = 1f, sy = blink) { mirror { s -> dot(s * 17f, -53f, 4.8f, Ink) }; dot(-15.4f, -54.6f, 1.5f, Color.White); dot(18.6f, -54.6f, 1.5f, Color.White) }
                line2("sdBL", "sdBR", Ink, thin)
            }
            mood == "hungry" -> {
                xf(ox = 0f, oy = -54f, sx = 1f, sy = blink) {
                    fill2("huL", "huR", Ink); dot(-14.8f, -55.2f, 2.1f, Color.White); dot(19.2f, -55.2f, 2.1f, Color.White)
                    dot(-19.6f, -51.6f, 1f, Color.White); dot(14.4f, -51.6f, 1f, Color.White)
                }
                line2("huBL", "huBR", Ink, thin)
            }
            mood == "sleepy" -> { fill2("syL", "syR", Ink); line2("syLL", "syLR", Ink, thin) }
            mood == "dirty" -> line2("dtL", "dtR", Ink, sw)
            mood == "sick" -> { val spin = 360f * cssProgress(t, 1600); mirror { s -> xf(s * 17f, -54f, rot = -s * spin) { line("spiral", Ink, thin) } } }
            else -> xf(ox = 0f, oy = -54f, sx = 1f, sy = blink) { mirror { s -> dot(s * 17f, -54f, 5.2f, Ink) }; dot(-15.2f, -55.8f, 1.6f, Color.White); dot(18.8f, -55.8f, 1.6f, Color.White) }
        }
        if (sp == "frog" && !sleep && mood != "dead") {
            val lid = if (mood == "sleepy") 0.5f else LID.at(cssProgress(t, 4800), EaseInOut)
            if (lid > 0.001f) mirror { s -> xf(ox = s * 18f, oy = -66.6f, sx = 1f, sy = lid) { drawCircle(pal.shade, 12.6f, Offset(s * 18f, -54f)) } }
        }
    }

    xf(0f, spec.mouthY) {
        if (pet.activity == "eat") {
            val p = cssProgress(t, 600)
            xf(ox = 0f, oy = -42f, sx = pulse(1f, 1.15f, p), sy = pulse(1f, 1.6f, p)) { drawMouth(sp, mood, sw) }
        } else drawMouth(sp, mood, sw)
    }

    fun tear(durMs: Int) {
        val p = cssProgress(t, durMs)
        xf(0f, TEAR_TY.at(p, EaseIn), sx = TEAR_S.at(p, EaseIn)) { fill("drop", Drop, TEAR_A.at(p, EaseIn)) }
    }
    when {
        mood == "happy" && sp != "chick" && sp != "axolotl" -> mirror { s -> oval(s * 31f, -45f, 6f, 3.5f, Blush, 0.75f) }
        mood == "sad" -> xf(-24f, -47f + eyesY) { tear(2400) }
        mood == "hungry" -> {
            val p = cssProgress(t, 1800)
            xf(5.2f, -39.5f + k3(0.45f, 0f, 0f, 12f, p, EaseIn) * 0.55f, sx = 0.55f, sy = 0.55f * k3(0.45f, 0.3f, 1f, 1f, p, EaseIn)) {
                fill("drop", Drop, k3(0.45f, 1f, 1f, 0f, p, EaseIn))
            }
            xf(ramp(-1.4f, 1.4f, cssProgress(t, 450, alternate = true)), 0f) { line("rumble", pal.shade, sw * 0.65f) }
        }
        mood == "sick" -> {
            val patch = c(0xB8E08F); oval(29f, -46f, 11f, 8f, patch, 0.62f); oval(-30f, -44f, 6.5f, 4.5f, patch, 0.62f)
            xf(33f, -70f, sx = 0.6f) { tear(3000) }
        }
    }
}

private fun DrawScope.drawMouth(sp: String, mood: String, sw: Float) = when (sp) {
    "chick" -> if (mood == "happy" || mood == "hungry") {
        oval(0f, -43.4f, 3.8f, 2.6f, Ink); shape("bkTop", c(0xF39C12), c(0xC97A06), 2f); shape("bkBot", c(0xF39C12), c(0xC97A06), 2f)
    } else shape("bkShut", c(0xF39C12), c(0xC97A06), 2f)
    "frog" -> when (mood) {
        "happy" -> { fill("f_happy", Ink); oval(0f, -39.4f, 5.5f, 2.4f, Blush) }
        "hungry" -> oval(0f, -41f, 9f, 5f, Ink)
        else -> line(if ("f_$mood" in PetPaths.map) "f_$mood" else "f_neutral", Ink, sw)
    }
    else -> when {
        mood == "happy" && sp == "axolotl" -> { fill("axHap", Ink); oval(0f, -40f, 5f, 2.3f, Blush) }
        mood == "happy" -> { fill("mHap", Ink); oval(0f, -41.2f, 3.6f, 1.8f, Blush) }
        mood == "hungry" -> oval(0f, -42f, 3.4f, 3.2f, Ink)
        mood == "sleepy" && sp == "axolotl" -> line("axSlp", Ink, sw)
        mood == "sleepy" -> oval(0f, -42f, 3f, 2.6f, Ink)
        "m_$mood" in PetPaths.map -> line("m_$mood", Ink, sw)
        sp == "axolotl" -> line("axNeu", Ink, sw)
        sp == "cat" -> line("cNeu", Ink, sw)
        else -> line("m_neutral", Ink, sw)
    }
}
