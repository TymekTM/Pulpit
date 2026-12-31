package app.pulpit.mobile.state

import androidx.compose.runtime.snapshots.Snapshot
import app.pulpit.mobile.proto.ChannelValue
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Test

class ChannelStoreTest {
    private fun num(v: Double) = JsonPrimitive(v)
    private fun change(ch: String, v: Double) = ChannelValue(ch, num(v))

    /** State objects that changed while [block] ran, as Compose would observe them. */
    private inline fun writesIn(block: () -> Unit): Set<Any> {
        val touched = mutableSetOf<Any>()
        val handle = Snapshot.registerApplyObserver { changed, _ -> touched.addAll(changed) }
        Snapshot.sendApplyNotifications()
        return try {
            block()
            Snapshot.sendApplyNotifications()
            touched
        } finally {
            handle.dispose()
        }
    }

    @Test
    fun aPatchWritesOnlyTheSlotsOfTheChannelsItCarries() {
        val store = ChannelStore(capacity = 4)
        store.seriesChannels = setOf("s")
        store.replace(mapOf("a" to num(1.0), "b" to num(2.0)), mapOf("s" to listOf(1.0, 2.0)))
        val a = store.value("a"); val b = store.value("b"); val s = store.series("s")
        val v0 = s.version.value

        val touched = writesIn { store.patch(listOf(change("s", 3.0), change("a", 9.0))) } // b is not mentioned

        assertEquals("only a's slot and s's feed may change", setOf<Any>(a, s.version), touched)
        assertEquals(num(9.0), a.value); assertEquals(num(2.0), b.value)
        val later = writesIn { store.patch(listOf(change("s", 4.0))) }
        assertEquals(setOf<Any>(s.version), later) // an append alone moves nothing else
        assertEquals(v0 + 2, s.version.value); assertEquals(listOf(1.0, 2.0, 3.0, 4.0), s.points())
        // the persisted snapshot still carries every channel
        assertEquals(mapOf("a" to num(9.0), "b" to num(2.0), "s" to num(4.0)), store.valueSnapshot())
        assertEquals(mapOf("s" to listOf(1.0, 2.0, 3.0, 4.0)), store.seriesSnapshot())
    }

    @Test
    fun anUnchangedValueIsNotRewritten() {
        val store = ChannelStore()
        store.patch(listOf(change("a", 1.0)))
        val a = store.value("a")
        assertTrue(a in writesIn { store.patch(listOf(change("a", 2.0))) })
        assertFalse(a in writesIn { store.patch(listOf(change("a", 2.0))) }) // same value: no recomposition
        assertTrue(a in writesIn { store.patch(listOf(ChannelValue("a", JsonNull))) })
    }

    @Test
    fun aFullSyncBlanksAbsentChannelsAndResetsHistory() {
        val store = ChannelStore(capacity = 3)
        store.seriesChannels = setOf("s", "t")
        store.replace(mapOf("a" to num(1.0), "b" to num(2.0)), mapOf("s" to listOf(1.0, 2.0)))
        val a = store.value("a"); val b = store.value("b"); val s = store.series("s")
        store.patch(listOf(change("s", 3.0), change("t", 7.0)))

        store.replace(mapOf("a" to num(1.0)), emptyMap())
        assertEquals(num(1.0), a.value); assertNull("b left the sync", b.value)
        assertEquals(listOf<Double>(), s.points()); assertEquals(0, s.size) // history is dropped for channels the sync no longer carries
        assertEquals(0, store.series("t").size)

        store.replace(mapOf("c" to num(5.0)), mapOf("s" to listOf(4.0, 5.0, 6.0, 7.0)))
        assertNull(a.value); assertEquals(num(5.0), store.value("c").value)
        assertEquals(listOf(5.0, 6.0, 7.0), s.points()) // capped to the newest samples
        assertEquals(mapOf("s" to listOf(5.0, 6.0, 7.0), "t" to emptyList<Double>()), store.seriesSnapshot())
    }

    @Test
    fun onlyNumericSeriesChannelsAccumulate() {
        val store = ChannelStore()
        store.patch(listOf(change("s", 1.0))) // not declared a series channel yet
        assertEquals(0, store.series("s").size)
        store.seriesChannels = setOf("s")
        store.patch(listOf(change("s", 1.0), change("s", 2.0), ChannelValue("s", JsonPrimitive("oops")), ChannelValue("s", JsonObject(emptyMap()))))
        assertEquals(listOf(1.0, 2.0), store.series("s").points()) // the latest value is still kept as a value
        assertEquals(JsonObject(emptyMap()), store.value("s").value)
        store.patch(listOf(change("other", 1.0)))
        assertEquals(0, store.series("other").size)
    }

    @Test
    fun snapshotCarriesSeriesChannelsButNoEmptyScalarFeeds() {
        val store = ChannelStore()
        store.seriesChannels = setOf("graph")
        store.replace(mapOf("a" to num(1.0)), mapOf("graph" to emptyList(), "old" to listOf(5.0)))
        assertEquals(mapOf("graph" to emptyList<Double>(), "old" to listOf(5.0)), store.seriesSnapshot()) // as the sync sent it
        store.series("a"); store.series("button") // scalar channels a non-graph tile asked about
        assertEquals(mapOf("graph" to emptyList<Double>(), "old" to listOf(5.0)), store.seriesSnapshot())
        store.patch(listOf(change("graph", 1.0), change("a", 2.0), change("button", 3.0)))
        assertEquals(mapOf("graph" to listOf(1.0), "old" to listOf(5.0)), store.seriesSnapshot())
    }

    @Test
    fun slotsCreatedLaterReadTheCurrentStateAndClearBlanksEverything() {
        val store = ChannelStore()
        store.replace(mapOf("a" to num(1.0)), mapOf("s" to listOf(1.0)))
        assertNull(store.value("missing").value)
        assertEquals(num(1.0), store.value("a").value); assertEquals(listOf(1.0), store.series("s").points())
        val late = store.value("late")
        store.patch(listOf(change("late", 2.0)))
        assertEquals(num(2.0), late.value)
        store.clear()
        assertNull(late.value); assertNull(store.value("a").value); assertTrue(store.valueSnapshot().isEmpty())
        assertEquals(0, store.series("s").size)
    }

    @Test
    fun ringMatchesTheListItReplacesAndNeverGrows() {
        val cap = 120
        val ring = SeriesRing(cap)
        assertEquals(emptyList<Double>(), ring.snapshot())
        val legacy = mutableListOf<Double>()
        val rnd = java.util.Random(1)
        repeat(2_000) {
            val v = rnd.nextDouble()
            ring.add(v); legacy.add(v)
            if (legacy.size > cap) legacy.removeAt(0)
            if (it % 97 == 0) assertEquals(legacy, ring.snapshot())
        }
        assertEquals(legacy, ring.snapshot()); assertEquals(cap, ring.size)
        val small = SeriesRing(3)
        for ((points, expected) in listOf(listOf(7.0, 8.0) to listOf(7.0, 8.0), (10..20).map(Int::toDouble) to listOf(18.0, 19.0, 20.0), emptyList<Double>() to emptyList<Double>())) {
            small.reset(points); assertEquals(expected, small.snapshot()); assertEquals(points.size.coerceAtMost(3), small.size)
        }
        assertThrows(IllegalArgumentException::class.java) { SeriesRing(0) }
    }

    @Test
    fun feedVersionAdvancesOnAppendAndResetOnly() {
        val feed = SeriesFeed(2); val v = feed.version.value
        feed.points(); assertEquals(v, feed.version.value)
        feed.add(1.0); assertEquals(v + 1, feed.version.value); assertEquals(1, feed.size)
        feed.reset(listOf(1.0, 2.0)); assertEquals(v + 2, feed.version.value)
        feed.reset(emptyList()); assertEquals(v + 3, feed.version.value); assertEquals(0, feed.size)
    }
}
