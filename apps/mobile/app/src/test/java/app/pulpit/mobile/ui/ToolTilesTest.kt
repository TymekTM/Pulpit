package app.pulpit.mobile.ui

import org.junit.Assert.*
import org.junit.Test

class ToolTilesTest {
    @Test
    fun extrapolationFormatAndDurationParsing() {
        assertEquals(35_000L, timerExtrapolateRemaining(60_000L, 15_000L, 1_000L, true, false, 11_000L))
        assertEquals(45_000L, timerExtrapolateRemaining(60_000L, 15_000L, 1_000L, false, false, 999_999L))
        assertEquals(0L, timerExtrapolateRemaining(60_000L, 0L, 0L, false, true, 5L))
        assertEquals(60_000L, timerExtrapolateRemaining(60_000L, 0L, 5_000L, true, false, 1_000L))
        assertEquals(25_000L, stopwatchExtrapolateElapsed(5_000L, 1_000L, true, 21_000L))
        assertEquals(5_000L, stopwatchExtrapolateElapsed(5_000L, 1_000L, false, 999_999L))

        for ((ms, exp) in listOf(5_000L to "00:05", 59_001L to "01:00", 65_000L to "01:05", 3_600_000L to "01:00:00")) {
            assertEquals(exp, formatMmSs(ms))
        }
        for ((s, exp) in listOf("05:00" to 300_000L, "1:30" to 90_000L, "45" to 45_000L, "1:00:00" to 3_600_000L, "abc" to 300_000L, null to 300_000L)) {
            assertEquals(exp, parseDurationString(s))
        }
    }

    @Test
    fun timerAndStopwatchTickDelaysMatchFormatMmSs() {
        assertEquals(1_000L, timerTickDelayMs(5_000L)); assertEquals(500L, timerTickDelayMs(1_500L))
        assertEquals(TICK_MIN_DELAY_MS, timerTickDelayMs(1_001L)); assertEquals(1_000L, timerTickDelayMs(1_000L))
        assertEquals(TICK_MIN_DELAY_MS, timerTickDelayMs(1L))
        assertEquals(TICK_MAX_DELAY_MS, timerTickDelayMs(0L)); assertEquals(TICK_MAX_DELAY_MS, timerTickDelayMs(-5L))

        assertEquals(501L, stopwatchTickDelayMs(1_500L)); assertEquals(1_000L, stopwatchTickDelayMs(1_001L))
        assertEquals(TICK_MIN_DELAY_MS, stopwatchTickDelayMs(2_000L)); assertEquals(TICK_MIN_DELAY_MS, stopwatchTickDelayMs(0L))

        for (v in 1L..3_500L) {
            val td = timerTickDelayMs(v)
            assertTrue(td in TICK_MIN_DELAY_MS..TICK_MAX_DELAY_MS)
            if (td > TICK_MIN_DELAY_MS) {
                val b = formatMmSs(v)
                assertEquals(b, formatMmSs(v - (td - 1))); assertNotEquals(b, formatMmSs(maxOf(0L, v - td)))
            }
            val sd = stopwatchTickDelayMs(v)
            assertTrue(sd in TICK_MIN_DELAY_MS..TICK_MAX_DELAY_MS)
            if (sd > TICK_MIN_DELAY_MS) {
                val b = formatMmSs(v)
                assertEquals(b, formatMmSs(v + sd - 1)); assertNotEquals(b, formatMmSs(v + sd))
            }
        }
    }
}
