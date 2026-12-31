package app.pulpit.mobile.state

import app.pulpit.mobile.proto.Board
import app.pulpit.mobile.proto.Tile
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class BoardCacheTest {
    @get:Rule val tmp = TemporaryFolder()

    /** Payloads deliberately differ in length, so interleaved bytes from two writers can never form one of them. */
    private fun payload(i: Int) = CachePayload(
        listOf(Board(i.toLong(), "board-$i-" + "x".repeat(20_000 + i * 1_000), tiles = (0 until 40).map { Tile(it.toLong()) })),
        mapOf("ch.$i" to JsonPrimitive(i), "pad" to JsonPrimitive("y".repeat(5_000 + i * 700))),
        mapOf("s$i" to listOf(1.0 * i, 2.0, 3.0)),
    )

    @Test
    fun overlappingSavesNeverPublishTornJsonOrStrayTempFiles() {
        val dir = tmp.newFolder()
        val cache = BoardCache(dir)
        val payloads = (0 until 6).map(::payload)
        cache.save(payloads[0])
        val valid = payloads.toSet()
        val stop = AtomicBoolean()
        val pool = Executors.newFixedThreadPool(7)
        try {
            // The reader races the writers: every load must decode to exactly one payload, never to a splice of two.
            val reader = pool.submit(Callable {
                var reads = 0L
                while (!stop.get()) {
                    val loaded = cache.load()
                    assertNotNull("cache went missing mid-save", loaded)
                    assertTrue("torn document: ${loaded?.boards?.map { it.name?.length }}", loaded in valid)
                    reads++
                }
                reads
            })
            val writers = payloads.map { p -> pool.submit { repeat(150) { cache.save(p) } } }
            writers.forEach { it.get(2, TimeUnit.MINUTES) }
            stop.set(true)
            assertTrue("reader never ran", reader.get(2, TimeUnit.MINUTES) > 0)
        } finally {
            pool.shutdownNow()
        }
        assertTrue(cache.load() in valid)
        assertEquals(listOf("board-cache.json"), dir.listFiles()!!.map { it.name })
    }

    @Test
    fun saveIsAtomicForTheReaderAndClearRemovesTheFile() {
        val dir = tmp.newFolder()
        val cache = BoardCache(dir)
        val first = payload(1); val second = payload(2)
        cache.save(first); assertEquals(first, cache.load())
        cache.save(second); assertEquals(second, cache.load())
        cache.clear(); assertNull(cache.load())
        cache.save(first); assertEquals(first, cache.load())
        assertEquals(listOf("board-cache.json"), dir.listFiles()!!.map { it.name })
    }
}
