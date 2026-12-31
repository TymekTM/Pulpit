package app.pulpit.mobile.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.PathParser
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Test

class PetTilesTest {
    @Test
    fun paletteStageStrokeBranchesAndPaths() {
        for ((sp, c) in mapOf("blob" to 0xFF1ABC9C, "cat" to 0xFF8FA6BD, "frog" to 0xFF7CB342, "chick" to 0xFFF7D154, "axolotl" to 0xFFF19BB4)) {
            assertEquals(Color(c), petPalette(sp).light)
        }
        assertEquals(petPalette("blob").shade, petPalette("dragon").shade)
        assertEquals(Color(0xFF1ABC9C), petAccent("dragon")[0])

        assertEquals(1.5f, petCreatureScale("adult"), 0f); assertEquals(1.1f, petCreatureScale("baby"), 0f)
        assertEquals(1.9f, petStrokeWidth("adult"), 0f); assertEquals(2.6f, petStrokeWidth("baby"), 0f); assertEquals(2.2f, petStrokeWidth("dead"), 0f)
        for ((st, br) in listOf("egg" to "egg", "hatching" to "hatching", "dead" to "dead", "baby" to "creature", "adult" to "creature")) {
            assertEquals(br, petSpriteBranch(st))
        }
        assertTrue(PetPaths.all.size > 60)
        for (d in PetPaths.all) assertTrue("no nodes for $d", PathParser().parsePathString(d).toNodes().isNotEmpty())
    }

    @Test
    fun animationMathAndCssProgress() {
        assertEquals(0f, EaseInOut(0f), 0f); assertEquals(1f, EaseInOut(1f), 0f); assertEquals(0.5f, EaseInOut(0.5f), 0.002f)
        assertTrue(EaseIn(0.5f) < 0.5f && EaseOut(0.5f) > 0.5f)
        var last = 0f; for (i in 1..20) { val v = Ease(i / 20f); assertTrue(v >= last); last = v }

        val tr = track(0f, 0f, 0.5f, 10f, 1f, 0f)
        assertEquals(0f, tr.at(0f, Linear), 0f); assertEquals(10f, tr.at(0.5f, Linear), 0f)
        assertEquals(5f, tr.at(0.25f, Linear), 1e-4f); assertEquals(5f, tr.at(0.75f, Linear), 1e-4f); assertEquals(0f, tr.at(1f, Linear), 0f)

        assertEquals(0.25f, cssProgress(250, 1000), 0f); assertEquals(0.25f, cssProgress(1250, 1000), 0f)
        assertEquals(0.75f, cssProgress(1250, 1000, alternate = true), 0f)
        assertEquals(0f, cssProgress(100, 1000, delayMs = 500), 0f)
        assertEquals(0.5f, cssProgress(0, 1000, delayMs = -500), 0f)
        assertEquals(0.75f, cssProgress(250, 1000, reverse = true), 0f)
    }

    @Test
    fun stateParsingClampingAndHelpers() {
        assertTrue(petStatLow(19)); assertFalse(petStatLow(20)); assertFalse(petStatLow(100))
        assertEquals(PetState(), parsePetState(null))
        assertEquals("egg", parsePetState(JsonPrimitive("Pet: hungry")).stage)

        val pet = parsePetState(Json.parseToJsonElement("""{"species":"axolotl","stage":"adult","mood":"hungry","activity":"idle","poos":7,"sleeping":false,"food":12,"fun":150,"rest":-3,"clean":55,"ageMs":1000}"""))
        assertEquals(PetState("axolotl", "adult", "hungry", "idle", 3, false, 12, 100, 0, 55), pet)

        val degraded = parsePetState(Json.parseToJsonElement("""{"species":"dog","stage":"teen","mood":"grumpy","activity":"fly"}"""))
        assertEquals(PetState("blob", "egg", "neutral", "idle"), degraded)
        assertEquals("sleep", parsePetState(Json.parseToJsonElement("""{"stage":"baby","sleeping":true}""")).activity)

        assertTrue(petShowsZzz(PetState(stage = "adult", activity = "sleep")))
        assertTrue(petShowsZzz(PetState(stage = "baby", activity = "sleep")))
        assertFalse(petShowsZzz(PetState(stage = "baby", mood = "sleepy")))
        assertFalse(petShowsZzz(PetState(stage = "egg", activity = "sleep")))
        assertFalse(petShowsZzz(PetState(stage = "dead", activity = "sleep")))
    }

    @Test
    fun framePacingSlowsDownOnceThePetSettles() {
        val lively = 1000L / PET_FPS_ACTIVE; val idle = 1000L / PET_FPS_IDLE
        assertTrue("idle stays gentle", idle in 40L..60L); assertTrue("active stays fluid", lively in 25L..40L); assertTrue(lively < idle)
        for (a in listOf("play", "eat", "pet")) assertEquals(a, lively, petFramePeriodMs("baby", a, 10_000))
        assertEquals(lively, petFramePeriodMs("hatching", "idle", 10_000)) // the egg wobbles fast whatever the activity
        assertEquals(lively, petFramePeriodMs("hatching", "sleep", 10_000))
        assertEquals(lively, petFramePeriodMs("adult", "idle", PET_ENTER_MS - 1)) // the pop-in
        assertEquals(idle, petFramePeriodMs("adult", "idle", PET_ENTER_MS))
        for ((st, a) in listOf("adult" to "idle", "adult" to "sleep", "baby" to "idle", "egg" to "idle", "dead" to "idle")) {
            assertEquals("$st/$a", idle, petFramePeriodMs(st, a, 10_000))
        }
    }

    @Test
    fun layerBoundsAreLocalToTheGroundPointAndCoverTheSpritesExtremes() {
        // saveLayer() reads its bounds in the current local space, and every layer is opened inside
        // xf(100f, 172f): the pet stands on (0, 0) and extends into negative y. A viewport-space
        // rect such as (-20, -20, 220, 220) clips the body and head, so pin the frame...
        assertEquals(Rect(-130f, -200f, 130f, 20f), PetLayerBounds)
        assertTrue(PetLayerBounds.left < 0f && PetLayerBounds.top < 0f && PetLayerBounds.right > 0f && PetLayerBounds.bottom > 0f)
        // ...and the traced extremes: a 1.5x adult mid play-bounce with part rotations and stroke widths,
        // plus the unscaled egg and ghost.
        for ((p, what) in listOf(
            Offset(0f, -149f) to "egg top", Offset(68f, -58f) to "egg side", Offset(-68f, -58f) to "egg side",
            Offset(-16f, -135f) to "ghost halo", Offset(-72f, -40f) to "ghost arm", Offset(72f, -40f) to "ghost arm",
            Offset(117f, -45f) to "cat tail", Offset(-114f, -35f) to "chick wing", Offset(114f, -35f) to "chick wing",
            Offset(-16f, -186f) to "stink curl", Offset(0f, -184f) to "blob sprout", Offset(-39f, -187f) to "cat ear",
            Offset(0f, 7f) to "chick foot", Offset(-101f, -60f) to "adult body",
        )) assertTrue("$what at $p falls outside the layer", PetLayerBounds.contains(p))
        assertTrue("an order of magnitude smaller than the old 800x800 layer", PetLayerBounds.width * PetLayerBounds.height * 10f < 800f * 800f)

        val a = RoundStrokes.of(2.6f)
        assertSame(a, RoundStrokes.of(2.6f)); assertNotSame(a, RoundStrokes.of(1.9f)); assertNotSame(a, RoundStrokes.of(2.6f * 0.85f))
        for (i in 0 until 64) RoundStrokes.of(i + 0.5f) // grows past its initial table without losing entries
        assertSame(a, RoundStrokes.of(2.6f)); assertSame(RoundStrokes.of(63.5f), RoundStrokes.of(63.5f))
        assertTrue(RoundStrokes.of(3f) is Stroke)
    }
}
