package app.pulpit.mobile.state

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.ByteArrayInputStream

class AssetDiskCacheTest {
    @get:Rule val tmp = TemporaryFolder()

    private fun bytes(n: Int, seed: Int = 7) = ByteArray(n) { ((it * 31 + seed) and 0xff).toByte() }
    private fun feed(b: ByteArray) = ByteArrayInputStream(b)
    private fun names(dir: File) = dir.listFiles()!!.map { it.name }.sorted()

    @Test
    fun putStreamStoresOnceAndGetReturnsTheSameFileTouched() {
        val dir = tmp.newFolder(); val cache = AssetDiskCache(dir)
        assertNull(cache.get("abc"))
        val payload = bytes(200_003) // a few buffers' worth, not a multiple of the 64 KB buffer
        val stored = cache.putStream("abc", feed(payload), 1L shl 20)!!
        assertEquals(File(dir, "abc"), stored)
        assertArrayEquals(payload, stored.readBytes())
        assertEquals(listOf("abc"), names(dir)) // no temp file left behind

        val stale = System.currentTimeMillis() - 100_000
        assertTrue(stored.setLastModified(stale))
        assertEquals(File(dir, "abc"), cache.get("abc")) // the same path; get() builds a fresh File wrapper
        assertTrue("a hit must refresh mtime for eviction", stored.lastModified() > stale)
    }

    @Test
    fun rejectsOversizedEmptyAndUnsafeEntriesWithoutLeavingPartials() {
        val dir = tmp.newFolder(); val cache = AssetDiskCache(dir)
        assertNull(cache.putStream("big", feed(bytes(70_000)), 64 * 1024)) // over the per-entry cap
        assertNull(cache.putStream("empty", feed(ByteArray(0)), 10))
        for (bad in listOf("../evil", "a/b", "..", "", "x.y", "a b")) {
            assertNull("put $bad", cache.putStream(bad, feed(bytes(10)), 10)); assertNull("get $bad", cache.get(bad))
        }
        assertTrue(names(dir).isEmpty()) // nothing half-written
        assertEquals(listOf(dir.name), dir.parentFile!!.listFiles()!!.map { it.name }) // and nothing escaped the directory

        assertNotNull(cache.putStream("exact", feed(bytes(64 * 1024)), 64 * 1024)) // exactly at the cap is fine
        assertEquals(64 * 1024L, cache.get("exact")!!.length())
        assertNotNull(cache.putStream("sha256-url_safe", feed(bytes(16)), 100)) // hex, base64url-style names pass
    }

    @Test
    fun aStreamThatDiesMidwayLeavesNoPartialEntry() {
        val dir = tmp.newFolder(); val cache = AssetDiskCache(dir)
        var served = 0
        val broken = object : InputStream() {
            override fun read(): Int = if (served++ < 3) 1 else throw IOException("connection reset")
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                if (served >= 3) throw IOException("connection reset")
                served++; java.util.Arrays.fill(b, off, off + len, 1); return len
            }
        }
        assertNull(cache.putStream("broken", broken, 1L shl 20))
        assertNull(cache.get("broken"))
        assertTrue(names(dir).isEmpty())
    }

    @Test
    fun evictsOldestByMtimeOnceOverBudgetAndAReadCountsAsUse() {
        val dir = tmp.newFolder(); val cache = AssetDiskCache(dir, maxBytes = 100)
        val a = cache.putStream("a", feed(bytes(40)), 100)!!; assertTrue(a.setLastModified(1000))
        val b = cache.putStream("b", feed(bytes(40)), 100)!!; assertTrue(b.setLastModified(2000))
        val c = cache.putStream("c", feed(bytes(40)), 100)!! // 120 bytes > 100: the oldest, a, is evicted
        assertNull(cache.get("a")); assertNotNull(cache.get("b")); assertEquals(listOf("b", "c"), names(dir))

        assertTrue(c.setLastModified(3000)); assertTrue(b.setLastModified(2500))
        cache.get("b") // b is read and becomes the newest; c is now the oldest
        cache.putStream("d", feed(bytes(40)), 100) // 120 > 100 again: c goes, b survives the read
        assertNull(cache.get("c")); assertNotNull(cache.get("b")); assertNotNull(cache.get("d"))
        assertEquals(listOf("b", "d"), names(dir))

        assertNull(cache.putStream("huge", feed(bytes(150)), 1000)) // bigger than the whole cache
        assertNull(cache.get("huge"))
        assertTrue(names(dir).isEmpty())
    }

    @Test
    fun sweepingTempFilesOnlyRemovesStaleOnes() {
        val dir = tmp.newFolder(); val cache = AssetDiskCache(dir)
        val stale = File(dir, "abc.stale.tmp").apply { writeBytes(bytes(10)); setLastModified(System.currentTimeMillis() - 2 * 60 * 60 * 1000) }
        val fresh = File(dir, "abc.fresh.tmp").apply { writeBytes(bytes(10)) }
        assertNotNull(cache.putStream("x", feed(bytes(10)), 100))
        assertFalse(stale.exists()); assertTrue(fresh.exists()); assertNotNull(cache.get("x"))
    }

    @Test
    fun sampleSizeIsTheSmallestPowerOfTwoThatFitsMaxDim() {
        assertEquals(2, computeSampleSize(1023, 1023, 512)) // used to truncate 1023 / 512 to 1: a 4 MB icon
        assertEquals(2, computeSampleSize(2500, 1400, 1280)) // used to be 1: a 14 MB background
        assertEquals(1, computeSampleSize(512, 512, 512))
        assertEquals(1, computeSampleSize(512, 300, 512))
        assertEquals(2, computeSampleSize(1024, 512, 512)) // exactly maxDim after halving
        assertEquals(4, computeSampleSize(1025, 100, 512)) // 1025 / 2 = 512.5 still over
        assertEquals(4, computeSampleSize(2048, 4096, 1024)) // the larger dimension decides
        assertEquals(4, computeSampleSize(100, 4000, 1000))
        assertEquals(8, computeSampleSize(4096, 4096, 512))
        assertEquals(1, computeSampleSize(-1, -1, 512)); assertEquals(1, computeSampleSize(0, 0, 0)); assertEquals(1, computeSampleSize(100, 100, 0))

        for (w in listOf(1, 3, 511, 512, 513, 1023, 1024, 1025, 2000, 4096, 8000)) for (h in listOf(1, 100, 513, 1300, 5000)) for (m in listOf(128, 512, 1280)) {
            val s = computeSampleSize(w, h, m)
            val label = "${w}x$h@$m"
            assertEquals("power of two for $label", 32, Integer.numberOfLeadingZeros(s) + Integer.numberOfTrailingZeros(s) + 1)
            assertTrue("fits $label", w.toDouble() / s <= m && h.toDouble() / s <= m)
            if (s > 1) assertTrue("smallest for $label", w.toDouble() / (s / 2) > m || h.toDouble() / (s / 2) > m)
        }
    }
}
