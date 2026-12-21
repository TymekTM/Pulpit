package app.pulpit.mobile.proto

import app.pulpit.mobile.ui.Season
import app.pulpit.mobile.ui.seasonOf
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

/** Golden fixture contract shared with crates/proto/tests/fixtures. */
class ProtoFixturesTest {
    private val json = PULPIT_JSON
    private fun fixture(name: String): Frame =
        json.decodeFromString(Frame.serializer(), checkNotNull(javaClass.classLoader?.getResourceAsStream(name)) { "missing $name" }.readBytes().decodeToString())
    private inline fun <reified T> typed(frame: Frame, kind: String): T {
        assertEquals(kind, frame.type)
        return json.decodeFromString(kotlinx.serialization.serializer(), frame.payload.toString())
    }

    @Test
    fun envelopeHandshakeErrorAndInteractionsParse() {
        for (n in listOf("hello", "welcome", "error", "boards.sync", "boards.delta", "board.open", "state.sync", "state.patch", "interaction", "server.shutdown")) {
            val f = fixture("$n.json"); assertEquals("fixture $n", 2, f.v); assertTrue("fixture $n", f.type.isNotEmpty())
        }
        val hf = fixture("hello.json"); assertEquals("h1", hf.id)
        val hello = typed<Hello>(hf, V2.TYPE_HELLO)
        assertEquals("pulpit-mobile", hello.client); assertEquals("Tablet salon", hello.name); assertEquals(listOf("graph", "list"), hello.capabilities)

        val wf = fixture("welcome.json"); assertEquals("h1", wf.ack)
        val w = typed<Welcome>(wf, V2.TYPE_WELCOME)
        assertEquals(2, w.protocol); assertEquals(7L, w.generation); assertEquals("Tablet salon", w.device.name); assertNull(w.token)
        assertEquals(V2.SHAPE_SERIES, w.channels["ext.si-cpu-usage"]!!.shape); assertEquals(120, w.channels["ext.si-cpu-usage"]!!.cap)
        assertEquals(100.0, w.channels["ext.si-cpu-usage"]!!.max!!, 0.0); assertNull(w.channels["ext.speaker-muted"]!!.max)
        assertEquals(V2.SHAPE_SCALAR, w.channels["ext.speaker-muted"]!!.shape); assertTrue("series" in w.capabilities && "gestures" in w.capabilities)

        val err = typed<ErrorPayload>(fixture("error.json"), V2.TYPE_ERROR)
        assertEquals("unknown-tile", err.code); assertEquals("no tile 42", err.message)

        val lp = typed<InteractionPayload>(fixture("interaction-longpress.json"), V2.TYPE_INTERACTION)
        assertEquals("long-press", lp.interaction); assertEquals(21L, lp.tile)

        val inf = fixture("interaction.json"); assertEquals("i9", inf.id)
        val inter = typed<InteractionPayload>(inf, V2.TYPE_INTERACTION)
        assertEquals(3L, inter.board); assertEquals(21L, inter.tile); assertEquals(V2.INT_SLIDE, inter.interaction); assertEquals(0.5, inter.args.value!!, 1e-9)
    }

    @Test
    fun boardsSyncDeltaAndStyleDefaultsParse() {
        val f = fixture("boards.sync.json"); assertNull(f.ack)
        val sync = typed<BoardsSync>(f, V2.TYPE_BOARDS_SYNC)
        assertEquals(7L, sync.generation); assertEquals(1, sync.boards.size)
        val board = sync.boards[0]
        assertEquals(3L, board.id); assertEquals(Background.color("#2c3e50"), board.background); assertEquals(7, board.tiles.size)

        val btn = board.tiles[0]
        assertEquals(17L, btn.id); assertEquals(0, btn.x); assertEquals(V2.KIND_BUTTON, btn.kind)
        assertEquals(StateRef("ext.speaker-muted", V2.SHAPE_SCALAR), btn.state)
        with(btn.style!!) {
            assertEquals("#F5AB35", color); assertEquals("#ED4245", color2)
            assertEquals("\uf026", icon); assertEquals("\uf028", icon2); assertEquals("Mute", title)
            assertEquals("#101010", borderColor); assertEquals("#f0f0f0", borderColor2)
            assertEquals("#ffe0e0", iconColor); assertEquals("#1db954", iconColor2)
            assertEquals("#ffcc00", titleColor); assertEquals("#00ffcc", titleColor2)
            assertEquals(2, titlePosition); assertEquals(1, titlePosition2)
            assertEquals("#1c1c1c", titleBoxColor); assertEquals("#2c2c2c", titleBoxColor2); assertEquals("1", shape2)
        }
        assertTrue(btn.assetHash!!.isNotEmpty() && btn.assetHash2!!.isNotEmpty())

        val legacy = json.decodeFromString(Style.serializer(), """{"color":"#123456"}""")
        assertEquals("#123456", legacy.color)
        for (v in listOf(legacy.borderColor, legacy.titleColor2, legacy.titlePosition, legacy.titlePosition2, legacy.titleBoxColor, legacy.titleBoxColor2, legacy.shape2)) assertNull(v)

        val slider = board.tiles[1]
        assertEquals(V2.KIND_SLIDER, slider.kind); assertEquals(2, slider.h); assertEquals(listOf(V2.INT_SLIDE), slider.interactions)

        val tool = board.tiles[2]
        assertEquals(30L, tool.id); assertEquals("tool-timer", tool.widgetHint())
        assertEquals("05:00", tool.param("duration")); assertEquals("play", tool.param("finish_action"))
        assertEquals("ext.tool-30", tool.state!!.channel); assertEquals(listOf(V2.INT_TAP, V2.INT_LONG_PRESS, V2.INT_DOUBLE_TAP), tool.interactions)

        val pet = board.tiles[3]
        assertEquals(31L, pet.id); assertEquals("pet", pet.widgetHint()); assertEquals("ext.pet", pet.state!!.channel)
        assertEquals(listOf(V2.INT_TAP, V2.INT_DOUBLE_TAP, V2.INT_LONG_PRESS), pet.interactions)

        val media = board.tiles[4]
        assertEquals(22L, media.id); assertEquals(V2.KIND_LIST, media.kind); assertEquals(listOf(V2.INT_TAP), media.interactions)
        assertEquals(StateRef("ext.media-now-playing", V2.SHAPE_SCALAR), media.state)

        val seek = board.tiles[5]
        assertEquals(23L, seek.id); assertEquals(V2.KIND_SLIDER, seek.kind); assertEquals("ext.media-progress", seek.state!!.channel)

        val member = board.tiles[6]
        assertEquals(41L, member.id); assertEquals(V2.KIND_SLIDER, member.kind); assertEquals("ext.user-volume_411916947773587456", member.state!!.channel)
        assertEquals(StateRef("ext.user-volume-label_411916947773587456", V2.SHAPE_SCALAR), member.textState)
        assertEquals(listOf(V2.INT_SLIDE, V2.INT_DOUBLE_TAP), member.interactions)

        val delta = typed<BoardsDelta>(fixture("boards.delta.json"), V2.TYPE_BOARDS_DELTA)
        assertEquals(8L, delta.generation); assertEquals(2, delta.ops.size)
        val ops = decodeDeltaOps(delta.ops, json)!!
        val tileSet = ops[0] as BoardOp.TileSet
        assertEquals(3L, tileSet.boardId); assertEquals(17L, tileSet.tile.id); assertTrue(tileSet.tile.interacts(V2.INT_PRESS_START))
        assertEquals(BoardOp.BoardRemove(9L), ops[1])
        assertEquals(emptyList<BoardOp>(), decodeDeltaOps(listOf(json.parseToJsonElement("""{"op":"tile-frobnicate","board":3}""")), json))
        assertNull(decodeDeltaOps(listOf(json.parseToJsonElement("""{"op":"board-remove","board":9}"""), json.parseToJsonElement("""{"op":"tile-set","board":3,"tile":{"id":"nope","x":"also-nope"}}""")), json))
    }

    @Test
    fun stateSyncAndPatchParse() {
        val sync = typed<StateSync>(fixture("state.sync.json"), V2.TYPE_STATE_SYNC)
        assertEquals("OFF", sync.values["ext.speaker-muted"]!!.jsonPrimitive.content)
        assertEquals(true, sync.values["discord.microphone-muted"]!!.jsonPrimitive.boolean)
        assertEquals(Season.CHRISTMAS, seasonOf(sync.values))
        assertEquals("16 dni", sync.values["ext.season-countdown"]!!.jsonPrimitive.content)
        val timer = sync.values["ext.tool-timer"]!!.jsonObject
        assertEquals(false, timer["running"]!!.jsonPrimitive.boolean); assertEquals(300000L, timer["durationMs"]!!.jsonPrimitive.long)
        val pet = sync.values["ext.pet"]!!.jsonObject
        assertEquals("cat", pet["species"]!!.jsonPrimitive.content); assertEquals("adult", pet["stage"]!!.jsonPrimitive.content)
        assertEquals(false, pet["sleeping"]!!.jsonPrimitive.boolean); assertEquals("Kot · Zadowolone", pet["label"]!!.jsonPrimitive.content)
        assertEquals(listOf(0.1, 0.42, 0.44), sync.series["ext.si-cpu-usage"])

        val patch = typed<StatePatch>(fixture("state.patch.json"), V2.TYPE_STATE_PATCH)
        assertEquals(3, patch.changes.size); assertEquals("discord.microphone-muted", patch.changes[0].channel)
        assertEquals(false, patch.changes[0].value.jsonPrimitive.boolean)
    }
}
