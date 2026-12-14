package app.pulpit.mobile.ui

import org.junit.Assert.*
import org.junit.Test

class SlideControlTest {
    private fun controller(throttleMs: Long = 60_000) = SlideDragController(SlideThrottle(throttleMs))

    @Test
    fun slideThrottleDropsForcesAndRespectsCadence() {
        val sent = mutableListOf<Float>()
        val t1 = SlideThrottle(60_000)
        t1.push(0.1f, send = sent::add); t1.push(0.2f, send = sent::add); t1.push(0.3f, send = sent::add)
        assertEquals(listOf(0.1f), sent)
        t1.push(0.9f, force = true, send = sent::add)
        assertEquals(listOf(0.1f, 0.9f), sent)

        sent.clear()
        val t0 = SlideThrottle(0)
        t0.push(0.1f, send = sent::add); t0.push(0.2f, send = sent::add)
        assertEquals(listOf(0.1f, 0.2f), sent)

        assertTrue(SLIDE_THROTTLE_MS in 100..150)
        sent.clear()
        val def = SlideThrottle()
        def.push(0.1f, send = sent::add); def.push(0.2f, send = sent::add)
        assertEquals(listOf(0.1f), sent)
    }

    @Test
    fun stepLimiterCrossingsRateLimitAndClamping() {
        var now = 1000L
        val lim = SliderStepLimiter(0.05f, 50L) { now }
        lim.reset(0.50f)
        assertFalse(lim.onMove(0.50f)); assertFalse(lim.onMove(0.52f)); assertFalse(lim.onMove(0.54f))
        assertTrue(lim.onMove(0.56f)) // t=1000 crosses into step 11
        now = 1010L; assertFalse(lim.onMove(0.62f)) // rate-limited
        now = 1030L; assertFalse(lim.onMove(0.67f))
        now = 1060L; assertTrue(lim.onMove(0.72f)) // 60ms elapsed
        now = 1120L; assertTrue(lim.onMove(0.53f)) // reverse drag

        lim.reset(0.95f)
        now = 1200L; assertTrue(lim.onMove(1.0f))
        now = 1300L; assertFalse(lim.onMove(1.5f))
        now = 1400L; assertTrue(lim.onMove(0.0f))
        now = 1500L; assertFalse(lim.onMove(-0.5f))

        var ticks = 0
        val ctrl = SlideDragController(SlideThrottle(0), lim)
        ctrl.start(0.20f) {}
        ctrl.move(0.22f, { ticks++ }) {}; assertEquals(0, ticks)
        now = 1600L; ctrl.move(0.30f, { ticks++ }) {}; assertEquals(1, ticks)
    }

    @Test
    fun dragControllerLifecycleEchoCancelAndSnap() {
        val s = controller()
        assertEquals(0.5f, s.current(null)); assertEquals(0.25f, s.current(0.25))
        assertEquals(1f, s.current(7.0)); assertEquals(0f, s.current(-7.0))

        val sent = mutableListOf<Float>()
        s.start(0.1f, sent::add); s.move(0.2f, sent::add); s.move(0.8f, sent::add)
        assertEquals(listOf(0.1f), sent); assertEquals(0.8f, s.current(0.9))
        s.onLive(0.9); assertEquals(0.8f, s.current(0.9)) // live ignored mid-drag
        s.end(0.9, sent::add)
        assertEquals(listOf(0.1f, 0.8f), sent); assertEquals(0.8f, s.current(0.9))
        s.onLive(0.9); assertEquals(0.8f, s.dragValue)
        assertEquals(0.68f, s.current(0.68)); s.onLive(0.68); assertNull(s.dragValue)
        assertEquals(0.4f, s.current(0.4)); assertEquals(0.2f, s.current(0.2))

        sent.clear()
        val s2 = controller()
        s2.start(0.3f, sent::add); s2.move(0.6f, sent::add); s2.cancel(0.2, sent::add)
        assertEquals(listOf(0.3f, 0.6f), sent); assertEquals(0.2f, s2.current(0.2))

        sent.clear()
        val s3 = controller()
        s3.end(0.7, sent::add); assertEquals(listOf(0.7f), sent); assertNull(s3.dragValue)

        val s4 = controller()
        s4.start(0.9f) {}; s4.end(0.9) {}; s4.snap(0.5f, 0.9)
        assertEquals(0.5f, s4.current(0.9)); s4.onLive(0.9); assertEquals(0.5f, s4.dragValue)
        assertEquals(0.5f, s4.current(0.5)); s4.onLive(0.5); assertNull(s4.dragValue)

        sent.clear()
        val s5 = controller()
        s5.snap(0.8333f, null); assertEquals(0.8333f, s5.current(null))
        s5.start(0.2f, sent::add); assertEquals(listOf(0.2f), sent); assertEquals(0.2f, s5.current(null))
    }
}
