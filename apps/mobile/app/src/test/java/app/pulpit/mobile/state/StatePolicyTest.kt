package app.pulpit.mobile.state

import app.pulpit.mobile.R
import app.pulpit.mobile.net.ConnState
import app.pulpit.mobile.proto.*
import kotlinx.coroutines.*
import org.junit.Assert.*
import org.junit.Test

class StatePolicyTest {
    private fun op(text: String) = BoardOp.from(PULPIT_JSON.parseToJsonElement(text), PULPIT_JSON)!!

    @Test
    fun applyBoardOpsCoversAllOpsAndIgnoresUnknown() {
        val boards = listOf(Board(1, "one", tiles = listOf(Tile(10), Tile(11))), Board(2, "two"))
        val set = applyBoardOps(boards, listOf(op("""{"op":"board-set","board":{"id":2,"name":"TWO"}}"""), op("""{"op":"board-set","board":{"id":3,"name":"three"}}""")))
        assertEquals(listOf("one", "TWO", "three"), set.map { it.name })

        val rem = applyBoardOps(boards, listOf(op("""{"op":"board-remove","board":1}""")))
        assertEquals(listOf(2L), rem.map { it.id })
        assertEquals(rem, applyBoardOps(rem, listOf(op("""{"op":"board-remove","board":99}"""))))

        val tSet = applyBoardOps(boards, listOf(op("""{"op":"tile-set","board":1,"tile":{"id":10,"kind":"slider"}}"""), op("""{"op":"tile-set","board":1,"tile":{"id":12,"kind":"knob"}}""")))
        assertEquals(listOf(10L to "slider", 11L to "button", 12L to "knob"), tSet[0].tiles.map { it.id to it.kind })

        val tRem = applyBoardOps(boards, listOf(op("""{"op":"tile-remove","board":1,"tile":10}""")))
        assertEquals(listOf(11L), tRem[0].tiles.map { it.id })
        assertTrue(applyBoardOps(tRem, listOf(op("""{"op":"tile-clear","board":1}""")))[0].tiles.isEmpty())

        val ignored = applyBoardOps(boards, listOf(
            op("""{"op":"tile-set","board":42,"tile":{"id":10}}"""),
            op("""{"op":"tile-remove","board":42,"tile":10}"""),
            op("""{"op":"tile-clear","board":42}"""),
        ))
        assertEquals(boards, ignored)
    }

    @Test
    fun linkAndScreenPolicy() {
        assertTrue(closesLinkOnBackground(false, false, false))
        assertFalse(closesLinkOnBackground(true, false, false))
        assertTrue(closesLinkOnBackground(true, true, false))
        assertTrue(closesLinkOnBackground(true, false, true))

        assertEquals(LinkStatus(R.string.main_link_connected, "192.0.2.1"), linkStatus(ConnState.Connected("192.0.2.1", 8500), "192.0.2.1"))
        assertEquals(LinkStatus(R.string.main_link_connecting, "192.0.2.1"), linkStatus(ConnState.Connecting("192.0.2.1", 8500), "192.0.2.1"))
        assertEquals(R.string.main_link_server_down, linkStatus(ConnState.ServerDown, "h").resId)
        assertEquals(R.string.main_link_unreachable, linkStatus(ConnState.Failed("timeout"), "h").resId)
        assertEquals(R.string.main_link_refused, linkStatus(ConnState.Failed("bad code", false), "h").resId)
        assertEquals(R.string.main_link_disconnected, linkStatus(ConnState.Disconnected, "h").resId)

        assertTrue(showsBoard(ConnState.Connected("h", 8500), false, false))
        assertFalse(showsBoard(ConnState.Connected("h", 8500), true, false, menuOpen = true))
        assertFalse(showsBoard(ConnState.Disconnected, true, false, menuOpen = true))
        assertTrue(showsBoard(ConnState.Disconnected, true, false, menuOpen = false))
        assertFalse(keepsScreenOn(true, true))
        assertTrue(keepsScreenOn(true, false))
    }

    @Test
    fun welcomeCatalogFillsItsGapsFromTheOfflineCache() {
        // A client that reaches the desktop before its producers push gets a
        // catalog without graph labels; the labels the previous session
        // cached fill the gaps, the server keeps the say on everything it sent.
        val cached = mapOf(
            "ext.si-load-cpu" to ChannelInfo(V2.SHAPE_SERIES, 120, "CPU Load", "%", 100.0),
            "ext.si-load-gb-ram" to ChannelInfo(V2.SHAPE_SERIES, 120, "RAM Usage", "GB", 31.9),
            "ext.gone" to ChannelInfo(V2.SHAPE_SCALAR, title = "Stale"),
        )
        val server = mapOf(
            "ext.si-load-cpu" to ChannelInfo(V2.SHAPE_SERIES, 60),
            "ext.si-load-gb-ram" to ChannelInfo(V2.SHAPE_SERIES, 120, "RAM", null, null),
            "ext.speaker-muted" to ChannelInfo(V2.SHAPE_SCALAR),
        )
        assertEquals(
            mapOf(
                "ext.si-load-cpu" to ChannelInfo(V2.SHAPE_SERIES, 60, "CPU Load", "%", 100.0),
                "ext.si-load-gb-ram" to ChannelInfo(V2.SHAPE_SERIES, 120, "RAM", "GB", 31.9),
                "ext.speaker-muted" to ChannelInfo(V2.SHAPE_SCALAR),
            ),
            mergeChannelMeta(server, cached),
        )
        assertEquals(server, mergeChannelMeta(server, emptyMap()))
        assertEquals(emptyMap<String, ChannelInfo>(), mergeChannelMeta(emptyMap(), cached))
    }

    @Test
    fun pairPollDecisionCancelErrorsDeadlineAndJobCancel() = runBlocking {
        var polls = 0
        assertEquals("approved", pollPairDecisionLoop(Long.MAX_VALUE, { 0L }, {}, { true }) { if (++polls < 2) "pending" else "approved" })
        assertEquals(2, polls)

        polls = 0
        assertNull(pollPairDecisionLoop(Long.MAX_VALUE, { 0L }, {}, { false }) { polls++; "pending" })
        assertEquals(0, polls)

        var calls = 0
        assertEquals("rejected", pollPairDecisionLoop(Long.MAX_VALUE, { 0L }, {}, { true }) {
            if (++calls == 1) throw java.io.IOException("wifi blip") else "rejected"
        })
        assertEquals(2, calls)

        var tick = 0L; polls = 0
        assertNull(pollPairDecisionLoop(3, { tick }, { tick++ }, { true }) { polls++; "pending" })
        assertEquals(3, polls)

        val job = launch { pollPairDecisionLoop(Long.MAX_VALUE, { 0L }, { delay(60_000) }, { true }) { "pending" } }
        job.cancel(); job.join()
    }
}
