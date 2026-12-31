package app.pulpit.mobile.state

import org.junit.Assert.*
import org.junit.Test
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

class BoundedLruTest {
    @Test
    fun readingAnEntryKeepsItAndEvictsTheLeastRecentlyUsedInstead() {
        val evicted = mutableListOf<String>()
        val lru = BoundedLru<String, Int>(3) { 1L }.apply { onEvict = evicted::add }
        lru.put("a", 1); lru.put("b", 2); lru.put("c", 3) // recency a < b < c
        assertEquals(1, lru["a"]) // a becomes the most recently used
        lru.put("d", 4) // over budget: b goes; a was inserted first but was just read, so it stays
        assertEquals(listOf("b"), evicted)
        val snap = lru.snapshot()
        assertEquals(listOf("c", "a", "d"), snap.keys.toList()) // least to most recently used
        assertNull(lru["b"]); assertEquals(1, lru["a"]); assertEquals(3, lru["c"]); assertEquals(4, lru["d"])
    }

    @Test
    fun containsLeavesRecencyAloneWhileGetRefreshesIt() {
        val checked = BoundedLru<String, Int>(2) { 1L }
        checked.put("a", 1); checked.put("b", 2)
        assertTrue("a" in checked) // a membership test is not a read
        checked.put("c", 3)
        assertNull(checked["a"]); assertEquals(2, checked["b"]); assertEquals(3, checked["c"])

        val read = BoundedLru<String, Int>(2) { 1L }
        read.put("a", 1); read.put("b", 2)
        assertEquals(1, read["a"]) // a read is a read
        read.put("c", 3)
        assertNull(read["b"]); assertEquals(1, read["a"]); assertEquals(3, read["c"])
    }

    @Test
    fun replacingAndRereadingMoveEntriesToTheNewEnd() {
        val evicted = mutableListOf<String>()
        val lru = BoundedLru<String, Int>(2) { 1L }.apply { onEvict = evicted::add }
        lru.put("a", 1); lru.put("b", 2); lru.put("a", 5) // b, a
        lru.put("c", 3) // b is the least recently used
        assertEquals(listOf("b"), evicted); assertEquals(5, lru["a"]); assertEquals(3, lru["c"])
        lru["c"] // a, c
        lru.put("d", 4) // a goes
        assertEquals(listOf("b", "a"), evicted); assertEquals(mapOf("c" to 3, "d" to 4), lru.snapshot())
    }

    @Test
    fun snapshotIsAnOrderedCopyThatDoesNotReorderTheLiveMap() {
        val lru = BoundedLru<String, Int>(10) { 1L }
        lru.put("a", 1); lru.put("b", 2); lru.put("c", 3)
        val snap = lru.snapshot()
        assertEquals(listOf("a", "b", "c"), snap.keys.toList())
        assertEquals(listOf("a", "b", "c"), lru.snapshot().keys.toList()) // copying left the order alone
        lru["a"]
        assertEquals(listOf("a", "b", "c"), snap.keys.toList()) // the earlier copy is untouched
        assertEquals(listOf("b", "c", "a"), lru.snapshot().keys.toList())
    }

    @Test
    fun concurrentReadersAndWritersStayWithinBudget() {
        val lru = BoundedLru<String, Int>(50) { 1L }
        val pool = Executors.newFixedThreadPool(4)
        try {
            val jobs = (0 until 4).map { t ->
                pool.submit {
                    for (i in 0 until 2_000) {
                        lru.put("t$t-$i", i)
                        lru["t${(t + 1) % 4}-${i / 2}"]
                        if (i % 97 == 0) "t$t-${i / 3}" in lru
                    }
                }
            }
            jobs.forEach { it.get(2, TimeUnit.MINUTES) }
        } finally {
            pool.shutdownNow()
        }
        val snap = lru.snapshot()
        assertTrue("cache over budget: ${snap.size}", snap.size <= 50)
        assertTrue(snap.isNotEmpty())
        lru.clear()
        assertTrue(lru.snapshot().isEmpty())
    }
}
