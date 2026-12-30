package app.pulpit.mobile.state

import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import app.pulpit.mobile.proto.ChannelValue
import app.pulpit.mobile.proto.V2
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** Fixed-capacity ring buffer for one series channel; [add] overwrites the oldest sample in place. */
internal class SeriesRing(private val cap: Int) {
    init { require(cap > 0) { "capacity must be positive" } }

    private val buf = DoubleArray(cap)
    private var head = 0 // index of the oldest sample
    var size = 0
        private set

    fun add(v: Double) {
        if (size < cap) { buf[(head + size) % cap] = v; size++ } else { buf[head] = v; head = (head + 1) % cap }
    }

    /** Replaces the contents with the newest [cap] samples of [points], oldest first. */
    fun reset(points: List<Double>) {
        val n = minOf(points.size, cap)
        for (i in 0 until n) buf[i] = points[points.size - n + i]
        head = 0; size = n
    }

    /** Oldest first. Allocates a fresh list, so read it once per redraw rather than per frame. */
    fun snapshot(): List<Double> = List(size) { buf[(head + it) % cap] }
}

/**
 * One channel's series plus a Compose-observable version counter. Appending bumps
 * [version] without building a list; a graph subscribes to the version and copies
 * [points] once per change. This replaces the `(history + point).takeLast(cap)` pair
 * that allocated two 120-element lists for every series channel on every patch,
 * whether or not a tile was displaying it.
 */
class SeriesFeed(capacity: Int = V2.SERIES_CAP) {
    private val ring = SeriesRing(capacity)
    private val tick = mutableIntStateOf(0)

    /** Changes on every [add] and [reset]. */
    val version: State<Int> get() = tick

    fun points(): List<Double> = ring.snapshot()
    val size: Int get() = ring.size

    internal fun add(v: Double) { ring.add(v); tick.intValue++ }
    internal fun reset(points: List<Double>) { ring.reset(points); tick.intValue++ }
}

/**
 * Live channel state with a Compose slot per channel. A patch writes only the slots for
 * the channels it carries: no map is copied and no unrelated tile recomposes, where the
 * previous whole-map `MutableStateFlow` re-evaluated every tile's derived state on each
 * 100 ms patch. The full maps remain available as snapshots for the offline cache.
 *
 * Not thread-safe: like the ViewModel that owns it, it is confined to the main thread.
 */
class ChannelStore(private val capacity: Int = V2.SERIES_CAP) {
    private val valueMap = HashMap<String, JsonElement>()
    private val feeds = HashMap<String, SeriesFeed>()
    private val slots = HashMap<String, MutableState<JsonElement?>>()

    /** Channels the welcome frame declares as series; only these accumulate history. */
    var seriesChannels: Set<String> = emptySet()

    /** The live value of [ch]. Recomposes its reader only when this channel's value changes. */
    fun value(ch: String): State<JsonElement?> = slots.getOrPut(ch) { mutableStateOf(valueMap[ch]) }

    /** The series of [ch], created on first use and kept for the store's lifetime. */
    fun series(ch: String): SeriesFeed = feeds.getOrPut(ch) { SeriesFeed(capacity) }

    /** Copy of every live value, for persistence. */
    fun valueSnapshot(): Map<String, JsonElement> = valueMap.toMap()

    /**
     * Copy of every series, for persistence: declared series channels (even while empty, as a
     * sync may send them) and any feed that holds samples. An empty feed for a scalar channel -
     * one a non-graph tile asked about - never reaches the cache file.
     */
    fun seriesSnapshot(): Map<String, List<Double>> = feeds.filter { (ch, feed) -> feed.size > 0 || ch in seriesChannels }.mapValues { it.value.points() }

    /** Applies a full `state.sync`. Every channel absent from [newValues] reads as null afterwards. */
    fun replace(newValues: Map<String, JsonElement>, newSeries: Map<String, List<Double>>) {
        valueMap.clear(); valueMap.putAll(newValues)
        for ((ch, slot) in slots) slot.value = valueMap[ch]
        for ((ch, feed) in feeds) if (ch !in newSeries) feed.reset(emptyList())
        for ((ch, points) in newSeries) series(ch).reset(points)
    }

    /** Applies a `state.patch`: only the channels present in [changes] are touched. */
    fun patch(changes: List<ChannelValue>) {
        for (change in changes) {
            val ch = change.channel
            valueMap[ch] = change.value
            slots[ch]?.let { it.value = change.value }
            if (ch in seriesChannels) (change.value as? JsonPrimitive)?.content?.toDoubleOrNull()?.let { series(ch).add(it) }
        }
    }

    fun clear() {
        valueMap.clear()
        for (slot in slots.values) slot.value = null
        for (feed in feeds.values) feed.reset(emptyList())
    }
}
