package app.pulpit.mobile.ui

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Test

class SeasonTest {
    @Test
    fun wireMappingFlakesAccentsAndBursts() {
        val on = { v: String -> seasonOf(mapOf(SEASON_CHANNEL to JsonPrimitive(v))) }
        for ((w, s) in listOf("christmas" to Season.CHRISTMAS, "halloween" to Season.HALLOWEEN, "easter" to Season.EASTER, "valentines" to Season.VALENTINES)) {
            assertEquals(s, on(w))
        }
        assertNull(on("off")); assertNull(on("ramadan"))
        assertNull(seasonOf(mapOf(SEASON_CHANNEL to JsonNull))); assertNull(seasonOf(mapOf(SEASON_CHANNEL to JsonPrimitive(true))))
        assertNull(seasonOf(emptyMap())); assertNull(seasonOf(mapOf("season" to JsonPrimitive("christmas"))))

        assertEquals(makeFlakes(20), makeFlakes(20))
        for (s in Season.entries) {
            val flakes = makeFlakes(34, look = s.ambient)
            assertEquals(Math.round(34 * s.ambient.share), flakes.size)
            for (f in flakes) assertTrue(f.x in 0f..1f && f.speed > 0f && f.radiusDp in s.ambient.sizeDp && f.color in s.ambient.colors.indices)
            val c = s.accent; val max = maxOf(c.red, c.green, c.blue); val d = max - minOf(c.red, c.green, c.blue)
            val hue = (when (max) { c.red -> 60f * (((c.green - c.blue) / d) % 6f); c.green -> 60f * ((c.blue - c.red) / d + 2f); else -> 60f * ((c.red - c.green) / d + 4f) }).let { if (it < 0f) it + 360f else it }
            assertTrue(minOf(hue, 360f - hue) >= 25f && c != PulpitColors.danger)
        }
        for (f in makeFlakes(30)) for (t in listOf(0f, 1f, 7.5f, 120f, 86_400f)) assertTrue(flakeY(f, t).let { it >= 0f && it < 1f })

        val start = 1_000_000_000L
        assertEquals(0f, burstProgress(start, start), 1e-6f)
        assertEquals(0.5f, burstProgress(start, start + BURST_MS * 500_000L), 1e-3f)
        assertEquals(1f, burstProgress(start, start + BURST_MS * 2_000_000L), 1e-6f)
        assertEquals(0f, burstProgress(start, start - 5), 1e-6f)
    }

    @Test
    fun singleValueLookupMatchesTheMapLookup() {
        for ((v, expected) in listOf("christmas" to Season.CHRISTMAS, "halloween" to Season.HALLOWEEN, "easter" to Season.EASTER, "valentines" to Season.VALENTINES, "off" to null, "ramadan" to null)) {
            assertEquals(expected, seasonOf(JsonPrimitive(v)))
            assertEquals(expected, seasonOf(mapOf(SEASON_CHANNEL to JsonPrimitive(v))))
        }
        assertNull(seasonOf(null as JsonElement?))
        assertNull(seasonOf(JsonNull)); assertNull(seasonOf(JsonPrimitive(true)))
        assertNull(seasonOf(JsonObject(emptyMap()) as JsonElement)) // a JsonObject is also a Map; force the element overload

    }
}
