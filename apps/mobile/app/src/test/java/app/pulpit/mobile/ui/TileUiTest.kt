package app.pulpit.mobile.ui

import app.pulpit.mobile.R
import app.pulpit.mobile.proto.*
import org.junit.Assert.*
import org.junit.Test

class TileUiTest {
    private val json = PULPIT_JSON
    private fun tile(wire: String) = json.decodeFromString(Tile.serializer(), wire)
    private fun fixturePayload(name: String): String {
        val stream = checkNotNull(javaClass.classLoader?.getResourceAsStream(name)) { "missing fixture $name" }
        return json.decodeFromString(Frame.serializer(), stream.readBytes().decodeToString()).payload.toString()
    }

    @Test
    fun tileFieldsTemplatesAndSliderDefault() {
        val tiles = json.decodeFromString(BoardsSync.serializer(), fixturePayload("boards.sync.json")).boards[0].tiles
        val btn = tiles[0]
        assertEquals(V2.KIND_BUTTON, btn.kind)
        assertEquals(StateRef("ext.speaker-muted", V2.SHAPE_SCALAR), btn.state)
        assertEquals("#F5AB35", btn.style!!.color); assertEquals("\uf026", btn.style!!.icon); assertEquals("Mute", btn.style!!.title)
        assertFalse(btn.interacts(V2.INT_PRESS_START)); assertFalse(btn.interacts(V2.INT_PRESS_END)); assertTrue(btn.interacts(V2.INT_TAP))

        val slider = tiles[1]
        assertEquals(V2.KIND_SLIDER, slider.kind); assertEquals(2, slider.h)
        assertTrue(slider.interacts(V2.INT_SLIDE)); assertFalse(slider.interacts(V2.INT_PRESS_START))

        val cfg = tile("""{"id":40,"kind":"slider","params":{"slider_default":0.8333},"interactions":["slide","double-tap"]}""")
        assertEquals(0.8333f, cfg.sliderDefault()); assertTrue(cfg.interacts(V2.INT_DOUBLE_TAP))
        for (bad in listOf("""{"id":41,"kind":"slider","params":{"slider_default":"x"}}""", """{"id":42,"kind":"slider","params":{"slider_default":1.5}}""", """{"id":43,"kind":"slider"}""")) {
            assertNull(tile(bad).sliderDefault())
        }

        val deltaTile = (json.decodeFromString(BoardsDelta.serializer(), fixturePayload("boards.delta.json")).ops.mapNotNull { BoardOp.from(it, json) }[0] as BoardOp.TileSet).tile
        assertTrue(deltaTile.interacts(V2.INT_PRESS_START) && deltaTile.interacts(V2.INT_PRESS_END) && deltaTile.interacts(V2.INT_TAP))

        assertEquals("button", templateFor(btn)); assertEquals("slider", templateFor(slider))
        for ((k, exp) in listOf("knob" to "knob", "graph" to "graph", "list" to "list", "toggle" to "toggle", "holo-deck" to "button")) {
            assertEquals(exp, templateFor(tile("""{"id":1,"kind":"$k"}""")))
        }
        val clock = tile("""{"id":1,"kind":"toggle","params":{"widget":"clock"}}""")
        assertEquals("clock", templateFor(clock)); assertEquals("clock", clock.widgetHint())
    }

    @Test
    fun gesturesSwipeTrackerAndReleaseDecision() {
        assertEquals(Swipe.Left, classifySwipe(-120f, 8f, SWIPE_MIN_PX))
        assertEquals(Swipe.Right, classifySwipe(140f, -12f, SWIPE_MIN_PX))
        for ((dx, dy) in listOf(-40f to 0f, 63f to 0f, 10f to -300f, 0f to 300f, 100f to 100f)) {
            assertEquals(Swipe.None, classifySwipe(dx, dy, SWIPE_MIN_PX))
        }
        val tr = GestureTracker()
        assertFalse(tr.consumed)
        tr.longPressed = true; assertTrue(tr.consumed); tr.reset(); assertFalse(tr.consumed)
        tr.moved = true; assertTrue(tr.consumed); tr.reset()
        tr.doubleTapped = true; assertTrue(tr.consumed)

        assertEquals(ReleaseDecision.Fire, releaseDecision(true, true, true, true))
        assertEquals(ReleaseDecision.Fire, releaseDecision(true, false, true, true))
        assertEquals(ReleaseDecision.Cancel, releaseDecision(true, true, false, false))
        assertEquals(ReleaseDecision.Fire, releaseDecision(false, true, false, false))
        assertEquals(ReleaseDecision.Cancel, releaseDecision(false, false, false, false))
        assertEquals(ReleaseDecision.Fire, releaseDecision(false, false, true, true))
        assertEquals(ReleaseDecision.Cancel, releaseDecision(false, true, false, false, tapSentFromOnTap = true))
    }

    @Test
    fun tileIconScaleAndShutdownGreeting() {
        for ((wh, exp) in listOf((1 to 1) to 1f, (2 to 1) to 1.25f, (1 to 2) to 1.25f, (2 to 2) to 1.5f, (3 to 2) to 1.6f, (8 to 8) to 1.6f, (0 to 0) to 1f, (-3 to 1) to 1f)) {
            assertEquals(exp, tileIconScale(wh.first, wh.second), 1e-6f)
        }
        for (h in listOf(21, 22, 23, 0, 3, 5)) assertEquals(R.string.main_goodnight, shutdownGreeting(h))
        for (h in listOf(6, 9, 12, 17, 20)) assertEquals(R.string.main_goodbye, shutdownGreeting(h))
    }
}
