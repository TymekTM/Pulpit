package app.pulpit.mobile.ui

import app.pulpit.mobile.proto.ChannelInfo
import app.pulpit.mobile.proto.PULPIT_JSON
import app.pulpit.mobile.proto.Tile
import org.junit.Assert.*
import org.junit.Test

class WidgetsTest {
    private val json = PULPIT_JSON
    private fun parseStatus(body: String, params: String? = null) = statusData(
        Tile(1, kind = "list", params = params?.let(json::parseToJsonElement)),
        json.parseToJsonElement(body),
    )

    @Test
    fun statusDataParsesRowsCompactWindowsAndSummary() {
        val full = parseStatus(
            """{"title":"AI dev work","rows":[{"label":"AGENTS","state":"header"},
                {"label":"fix editor","value":"working","state":"working","provider":"claude"},
                {"label":"GLM 5h","value":"62.1M","state":"ok","percent":62.4},
                {"label":"wait review","value":"","state":"attention"}],
                "compact":[{"provider":"claude","count":2,"state":"working"},{"provider":"zcode","count":1}],
                "summary":"GLM 5h 62%"}""",
        )!!
        assertEquals(4, full.rows.size); assertEquals("header", full.rows[0].state); assertTrue(full.rows[0].isHeader)
        assertEquals("claude", full.rows[1].provider); assertEquals(62.4, full.rows[2].percent!!, 1e-9); assertEquals("attention", full.rows[3].state)
        assertEquals(2, full.compact.size); assertEquals(1, full.compact[1].count); assertEquals("working", full.compact[1].state)
        assertEquals("GLM 5h 62%", full.summary)

        for (raw in listOf("""{"summary":"x"}""", """["one","two"]""", "12")) assertNull(parseStatus(raw))
        assertNull(statusData(Tile(1, kind = "list"), null))

        val def = parseStatus("""{"rows":[{}]}""")!!
        assertEquals(1, def.rows.size); assertEquals("off", def.rows[0].state); assertFalse(def.rows[0].isHeader)
        assertNull(def.rows[0].percent); assertEquals(0, def.compact.size); assertEquals("", def.summary)

        val winPayload = """{"rows":[{"label":"PLANS","state":"header"},
            {"label":"GLM 5h","value":"62.1M","state":"ok","percent":62.4},
            {"label":"GLM week","value":"31.0M","state":"ok","percent":31.2}],"summary":"GLM week 31%"}"""
        val only5h = parseStatus(winPayload, """{"windows":["5h"]}""")!!
        assertEquals(listOf("PLANS", "GLM 5h"), only5h.rows.map { it.label }); assertEquals("GLM 5h 62%", only5h.summary)
        val noFilter = parseStatus(winPayload)!!
        assertEquals(3, noFilter.rows.size); assertEquals("GLM 5h 62%", noFilter.summary)
        val none = parseStatus(winPayload, """{"windows":[]}""")!!
        assertEquals(listOf("PLANS"), none.rows.map { it.label }); assertEquals("GLM week 31%", none.summary)

        assertEquals("", parseStatus("""{"rows":[{"label":"GLM 5h","state":"ok","percent":62.4}],"summary":"GLM 5h 62%","hide_summary":true}""")!!.summary)
        assertEquals("zcode", laneProvider("GLM 5h")); assertEquals("claude", laneProvider("Claude week")); assertEquals("", laneProvider(""))
    }

    @Test
    fun statusDataParsesAndSanitizesMediaFields() {
        val hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        val media = parseStatus(
            """{"title":"Spotify","rows":[{"label":"Track","value":"Song"},{"label":"Artist","value":"A, B"}],
                "compact":"Song — Artist","summary":"Song — Artist","image":"$hash",
                "progress":{"position_ms":61234,"duration_ms":201000,"playing":true},"provider":"Spotify"}""",
        )!!
        assertEquals(2, media.rows.size); assertEquals(hash, media.image)
        assertEquals(StatusProgress(61234, 201000, true), media.progress)
        assertEquals("spotify", media.provider); assertEquals(0, media.compact.size); assertEquals("Song — Artist", media.summary)

        val plain = parseStatus("""{"rows":[{"label":"Status","value":"Nothing playing"}],"compact":"Nothing playing","summary":"Nothing playing"}""")!!
        assertNull(plain.image); assertNull(plain.progress); assertNull(plain.provider)

        for (bad in listOf(
            """{"rows":[{"label":"Track","value":"Song"}],"image":"","progress":{"position_ms":"x","duration_ms":201000,"playing":true}}""",
            """{"rows":[{"label":"Track","value":"Song"}],"image":42,"progress":{"position_ms":-5,"duration_ms":0,"playing":"yes"}}""",
            """{"rows":[{"label":"Track","value":"Song"}],"image":{"hash":"9f86d081"},"progress":[61234,201000,true],"provider":{"brand":"spotify"}}""",
        )) {
            val d = parseStatus(bad)!!
            assertNull(d.image); assertNull(d.progress); assertNull(d.provider)
        }
    }

    @Test
    fun statusProgressExtrapolatesClampsAndFormats() {
        val playing = StatusProgress(60_000, 200_000, true)
        val paused = playing.copy(playing = false)
        assertEquals(120_000, statusProgressAt(playing, 1_000, 61_000))
        assertEquals(61_234, statusProgressAt(playing, 1_000, 2_234))
        assertEquals(200_000, statusProgressAt(playing, 1_000, 5_000_000))
        assertEquals(60_000, statusProgressAt(paused, 1_000, 61_000))
        assertEquals(60_000, statusProgressAt(paused, 1_000, 9_999_999))
        assertEquals(60_000, statusProgressAt(playing, 5_000, 4_000))
        assertEquals(200_000, statusProgressAt(StatusProgress(250_000, 200_000, false), 0, 10))
        assertEquals(0, statusProgressAt(StatusProgress(-3_000, 200_000, false), 0, 10))

        for ((ms, exp) in listOf(0L to "0:00", 5_400L to "0:05", 61_000L to "1:01", 201_000L to "3:21", -1L to "0:00")) {
            assertEquals(exp, mmss(ms))
        }
    }

    @Test
    fun boundedGraphKeepsItsScaleAndTimeAxis() {
        assertEquals(100.0, graphMax(ChannelInfo("series", suffix = "%"))!!, 0.0)
        assertEquals(31.9, graphMax(ChannelInfo("series", suffix = "GB", max = 31.9))!!, 0.0)
        assertNull(graphMax(ChannelInfo("series", suffix = "k"))); assertNull(graphMax(null))
        assertEquals("37", pointText(37.0)); assertEquals("12.4", pointText(12.4))

        val idle = gaugePoints(listOf(1.0, 3.0), 100.0)
        assertTrue("idle noise stays at the bottom", idle.all { it.second > 0.9 })
        assertEquals(1.0, idle.last().first, 1e-9); assertEquals(1.0 - 1.0 / 59, idle.first().first, 1e-9)
        assertEquals(0.02, gaugePoints(listOf(100.0), 100.0).single().second, 1e-9)
        val full = gaugePoints(List(120) { 50.0 }, 100.0)
        assertEquals(GAUGE_SLOTS, full.size); assertEquals(0.0, full.first().first, 1e-9)
        assertTrue(gaugePoints(listOf(80.0, 160.0), 100.0).all { it.second in 0.0..1.0 })
    }

    @Test
    fun sparklineAndDownsample() {
        assertEquals(0.95, sparkY(2.0, 2.0, 2.0), 1e-9)
        assertEquals(0.05, sparkY(4.0, 2.0, 2.0), 1e-9)
        assertEquals(0.5, sparkY(3.0, 2.0, 2.0), 1e-9)
        assertEquals(0.90, sparkY(2.0, 2.0, 2.0) - sparkY(4.0, 2.0, 2.0), 1e-9)
        var last = sparkY(10.0, 10.0, 30.0)
        for (i in 1..10) { val y = sparkY(10.0 + 3.0 * i, 10.0, 30.0); assertTrue(y < last); last = y }

        assertEquals(listOf(1.0, 2.0, 3.0), downsample(listOf(1.0, 2.0, 3.0), 40))
        assertEquals(listOf(3.0, 15.0), downsample(listOf(2.0, 4.0, 10.0, 20.0), 2))
        val pts = downsample((1..120).map(Int::toDouble), 40)
        assertEquals(40, pts.size); assertTrue(pts.zipWithNext().all { (a, b) -> a <= b })
        assertEquals(2.0, pts.first(), 1e-9); assertEquals(119.0, pts.last(), 1e-9)
    }
}
