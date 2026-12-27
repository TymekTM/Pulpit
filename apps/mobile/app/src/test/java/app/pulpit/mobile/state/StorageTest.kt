package app.pulpit.mobile.state

import app.pulpit.mobile.proto.Board
import app.pulpit.mobile.proto.ChannelInfo
import app.pulpit.mobile.proto.Tile
import app.pulpit.mobile.proto.V2
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayInputStream
import java.io.File
import java.util.*

class StorageTest {
    @get:Rule val tmp = TemporaryFolder()

    @Test
    fun boardCacheRoundtripJunkFutureAndClear() {
        val dir = tmp.newFolder()
        val cache = BoardCache(dir)
        val tile = Json.decodeFromString(Tile.serializer(), """{"id":1,"kind":"button"}""")
        val payload = CachePayload(
            listOf(Board(7, "All In One", 6, 4, 2, tiles = listOf(tile))),
            mapOf("ext.volume" to JsonPrimitive(42), "ext.label" to JsonPrimitive("GLM 5h")),
            mapOf("ext.chart" to listOf(1.5, 2.5, 3.0)),
            mapOf("ext.chart" to ChannelInfo(V2.SHAPE_SERIES, 120, "CPU Load", "%", 100.0)),
        )
        cache.save(payload)
        val loaded = cache.load()
        assertEquals(payload, loaded)
        assertEquals(42, loaded?.values?.get("ext.volume")?.jsonPrimitive?.content?.toInt())
        assertEquals(1, loaded?.boards?.single()?.tiles?.size)
        assertEquals(100.0, loaded?.channels?.get("ext.chart")?.max!!, 0.0)

        cache.clear(); assertNull(cache.load())
        File(dir, "board-cache.json").writeText("{\"boards\": [torn")
        assertNull(cache.load())
        assertNull(BoardCache(tmp.newFolder()).load())
        // Caches written before the catalog was kept offline still decode.
        val old = decodeCache("""{"boards":[],"values":{},"series":{},"futureField":1}""")!!
        assertTrue(old.boards.isEmpty()); assertTrue(old.channels.isEmpty())
    }

    @Test
    fun boundedLruBudgetEvictionAndSnapshot() {
        val evicted = mutableListOf<String>()
        val lru = BoundedLru<String, Int>(10) { it.toLong() }.apply { onEvict = evicted::add }
        lru.put("a", 3); lru.put("b", 4)
        val snap = lru.snapshot()
        assertEquals(mapOf("a" to 3, "b" to 4), snap)
        lru.put("a", 5); lru.put("a", 2); lru.put("b", 7) // weight 9 <= 10, replaced not doubled
        assertEquals(2, lru["a"]); assertEquals(7, lru["b"]); assertTrue(evicted.isEmpty())
        assertEquals(mapOf("a" to 3, "b" to 4), snap) // snapshot is a copy

        val lru2 = BoundedLru<String, Int>(10) { it.toLong() }.apply { onEvict = evicted::add }
        evicted.clear()
        lru2.put("a", 4); lru2.put("b", 4); lru2.put("c", 4)
        assertEquals(listOf("a"), evicted); assertNull(lru2["a"]); assertEquals(4, lru2["b"]); assertEquals(4, lru2["c"])

        evicted.clear()
        lru2.put("huge", 100)
        assertTrue("huge" in evicted); assertFalse("huge" in lru2); assertTrue(lru2.snapshot().isEmpty())

        evicted.clear()
        lru2.put("x", 1); lru2.clear()
        assertTrue(lru2.snapshot().isEmpty()); assertTrue(evicted.isEmpty())
    }

    @Test
    fun readAtMostEnforcesByteCap() {
        val small = ByteArray(100) { it.toByte() }
        assertArrayEquals(small, readAtMost(ByteArrayInputStream(small), 1024))
        val exact = ByteArray(64) { 7 }
        assertArrayEquals(exact, readAtMost(ByteArrayInputStream(exact), 64))
        assertNull(readAtMost(ByteArrayInputStream(ByteArray(65) { 7 }), 64))
        assertNull(readAtMost(ByteArrayInputStream(ByteArray(256 * 1024) { 3 }), 64 * 1024))
        assertEquals(0, readAtMost(ByteArrayInputStream(ByteArray(0)), 10)?.size)
    }

    @Test
    fun tokenVaultLoadMigrationAndEnvelope() {
        val iv = ByteArray(12) { it.toByte() }; val ct = byteArrayOf(1, 2, 3, 4)
        val never: (ByteArray, ByteArray) -> String? = { _, _ -> throw AssertionError("must not decrypt") }
        for (raw in listOf(null, "", "   ")) assertEquals(TokenLoad(null, false), planTokenLoad(raw, never))
        assertEquals(TokenLoad("legacy-tok", true), planTokenLoad("legacy-tok", never))

        val env = encodeEnvelope(iv, ct)
        assertTrue(env.startsWith("enc1:"))
        val (dIv, dCt) = decodeEnvelope(env)!!
        assertEquals(iv.toList(), dIv.toList()); assertEquals(ct.toList(), dCt.toList())

        val ok = planTokenLoad(env) { i, d -> assertEquals(iv.toList(), i.toList()); assertEquals(ct.toList(), d.toList()); "tok" }
        assertEquals(TokenLoad("tok", false), ok)
        assertEquals(TokenLoad(null, true), planTokenLoad(env) { _, _ -> null })
        assertEquals(TokenLoad(null, true), planTokenLoad(env) { _, _ -> error("broken") })

        for (bad in listOf("enc1:", "enc1:zz:zz", "enc1:00", "enc1:00:00:00", "enc1:0:00")) {
            assertEquals("raw=$bad", TokenLoad(null, true), planTokenLoad(bad) { _, _ -> "tok" })
            assertNull("raw=$bad", decodeEnvelope(bad))
        }
        for (bad in listOf("", "tok", "enc:00:00")) assertNull(decodeEnvelope(bad))
    }

    @Test
    fun plogFormattingAndRotation() {
        assertEquals("2026-10-03T14:21:53Z I PulpitViewModel reconnect attempt 2", Plog.formatLine(1791037313000L, "I", "PulpitViewModel", "reconnect attempt 2"))
        val cal = Calendar.getInstance(TimeZone.getTimeZone("UTC")).apply { timeInMillis = 1791037313000L }
        assertEquals("2026-10-03.log", Plog.fileName(cal.time))
        val names = listOf("2026-10-01.log", "2026-10-03.log", "2026-09-28.log", "2026-10-02-1790000000000.log", "2026-10-02.log")
        assertEquals(listOf("2026-10-02-1790000000000.log", "2026-10-02.log", "2026-10-03.log"), Plog.keepNames(names, 3))
    }
}
