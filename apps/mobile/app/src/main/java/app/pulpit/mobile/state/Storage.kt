package app.pulpit.mobile.state

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import app.pulpit.mobile.proto.Board
import app.pulpit.mobile.proto.ChannelInfo
import app.pulpit.mobile.proto.PULPIT_JSON
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonElement
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.io.InputStream
import java.security.KeyStore
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Reads up to [cap] bytes from [input], returning null if the stream exceeds [cap]. */
fun readAtMost(input: InputStream, cap: Int): ByteArray? {
    val out = ByteArrayOutputStream(minOf(cap, 64 * 1024))
    val buf = ByteArray(64 * 1024)
    var total = 0
    while (true) {
        val n = input.read(buf)
        if (n < 0) return out.toByteArray()
        total += n
        if (total > cap) return null
        out.write(buf, 0, n)
    }
}

/**
 * Weight-bounded LRU. The backing map is access-ordered, so [get] moves an entry to the
 * most-recently-used end just like [put] does and eviction drops the least recently
 * *read* entry instead of the least recently stored one. [contains] only tests membership
 * and leaves the order alone - read with [get] when an entry is about to be displayed.
 * [snapshot] copies in recency order without reordering the original.
 */
class BoundedLru<K, V>(private val maxWeight: Long, private val weightOf: (V) -> Long) {
    private val map = LinkedHashMap<K, V>(16, 0.75f, true)
    private var weight = 0L
    var onEvict: ((K) -> Unit)? = null

    @Synchronized operator fun contains(key: K) = map.containsKey(key)
    @Synchronized operator fun get(key: K): V? = map[key]
    @Synchronized fun clear() { map.clear(); weight = 0L }
    @Synchronized fun snapshot(): Map<K, V> = LinkedHashMap(map)

    @Synchronized fun put(key: K, value: V) {
        map.remove(key)?.let { weight -= weightOf(it) }
        map[key] = value
        weight += weightOf(value)
        val it = map.entries.iterator()
        while (weight > maxWeight && it.hasNext()) {
            val (k, v) = it.next()
            weight -= weightOf(v)
            it.remove()
            onEvict?.invoke(k)
        }
    }
}

/** Last snapshot the server sent; `channels` is the welcome catalog the graphs scale by. */
@Serializable
data class CachePayload(
    val boards: List<Board>, val values: Map<String, JsonElement>, val series: Map<String, List<Double>>,
    val channels: Map<String, ChannelInfo> = emptyMap(),
)

fun decodeCache(text: String) = runCatching { PULPIT_JSON.decodeFromString<CachePayload>(text) }.getOrNull()

/**
 * Content-addressed disk cache for asset payloads: one immutable `<hash>` file per entry
 * under [dir]. [get] refreshes an entry's mtime, so trimming oldest-mtime-first is a LRU
 * that survives process restarts. [putStream] spools a download straight to disk through
 * a fixed buffer - nothing is buffered on the heap - and only publishes the file once it
 * is complete and within the per-entry cap.
 */
class AssetDiskCache(private val dir: File, private val maxBytes: Long = DEFAULT_MAX_BYTES) {
    private val lock = Any()

    init { require(maxBytes > 0) { "maxBytes must be positive" } }

    /** The cached payload for [hash], or null when absent, empty, or [hash] is not a safe file name. */
    fun get(hash: String): File? {
        val f = file(hash) ?: return null
        return synchronized(lock) { if (f.isFile && f.length() > 0L) { f.setLastModified(System.currentTimeMillis()); f } else null }
    }

    /**
     * Copies [input] into the cache as [hash]. Returns the stored file, or null when the
     * stream is empty, longer than [maxBytes] or fails to write; a rejected download never
     * leaves a partial file behind. Readers never see a half-written entry: the temp file
     * is renamed into place only once complete.
     */
    fun putStream(hash: String, input: InputStream, maxBytes: Long): File? {
        val target = file(hash) ?: return null
        val tmp = File(dir, "$hash.${UUID.randomUUID()}$TMP_SUFFIX")
        var stored = false
        return try {
            dir.mkdirs()
            FileOutputStream(tmp).use { out ->
                val buf = ByteArray(BUFFER_BYTES)
                var total = 0L
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    total += n
                    if (total > maxBytes) return null
                    out.write(buf, 0, n)
                }
                if (total == 0L) return null
            }
            tmp.setLastModified(System.currentTimeMillis())
            synchronized(lock) { stored = publish(tmp, target) }
            if (stored) target else null
        } catch (_: Exception) {
            null
        } finally {
            if (!stored) tmp.delete()
        }
    }

    private fun file(hash: String) = if (SAFE_NAME.matches(hash)) File(dir, hash) else null

    /** Renames [tmp] over [target], then trims the directory. Runs under [lock]. */
    private fun publish(tmp: File, target: File): Boolean {
        if (!tmp.renameTo(target)) { target.delete(); if (!tmp.renameTo(target)) return false }
        trim(target)
        return target.isFile
    }

    /** Evicts oldest-mtime entries until the cache fits [maxBytes]; [keep] is evicted only if it alone overflows. */
    private fun trim(keep: File) {
        val files = dir.listFiles() ?: return
        val now = System.currentTimeMillis()
        var total = 0L
        val evictable = ArrayList<File>()
        for (f in files) when {
            f == keep -> total += f.length()
            f.name.endsWith(TMP_SUFFIX) -> if (now - f.lastModified() > STALE_TMP_MS) f.delete()   // orphaned by a killed download
            f.isFile -> { total += f.length(); evictable += f }
        }
        if (total <= maxBytes) return
        evictable.sortBy { it.lastModified() }
        for (f in evictable) {
            if (total <= maxBytes) break
            val len = f.length()
            if (f.delete()) total -= len
        }
        if (total > maxBytes) keep.delete()
    }

    companion object {
        const val DEFAULT_MAX_BYTES = 64L * 1024 * 1024
        private const val BUFFER_BYTES = 64 * 1024
        private const val TMP_SUFFIX = ".tmp"
        private const val STALE_TMP_MS = 60L * 60 * 1000
        private val SAFE_NAME = Regex("[A-Za-z0-9_-]{1,128}")
    }
}

class BoardCache(private val dir: File) {
    private val file = File(dir, "board-cache.json")
    private val writeLock = Any()
    fun load() = runCatching { file.readText() }.getOrNull()?.let(::decodeCache)
    fun clear() { runCatching { file.delete() } }

    /**
     * Publishes [payload] through a unique temp file and an atomic rename. Saves are
     * serialized by [writeLock]: `boards.sync` and `state.sync` arrive back-to-back, and
     * two writers sharing one temp path could interleave their bytes and rename a torn
     * JSON document into place.
     */
    fun save(payload: CachePayload) {
        runCatching {
            synchronized(writeLock) {
                dir.mkdirs()
                val tmp = File(dir, "board-cache.${UUID.randomUUID()}.tmp")
                try {
                    tmp.writeText(PULPIT_JSON.encodeToString(payload))
                    if (!tmp.renameTo(file)) { file.delete(); check(tmp.renameTo(file)) }
                } finally {
                    tmp.delete()
                }
            }
        }
    }
}

data class TokenLoad(val token: String?, val rewrite: Boolean)

private const val TOKEN_SCHEME = "enc1"
private const val TOKEN_PREFIX = "$TOKEN_SCHEME:"
private const val HEX = "0123456789abcdef"

fun planTokenLoad(raw: String?, decrypt: (ByteArray, ByteArray) -> String?): TokenLoad {
    if (raw.isNullOrBlank()) return TokenLoad(null, false)
    if (!raw.startsWith(TOKEN_PREFIX)) return TokenLoad(raw, true)
    val (iv, data) = decodeEnvelope(raw) ?: return TokenLoad(null, true)
    val token = runCatching { decrypt(iv, data) }.getOrNull()?.takeIf { it.isNotBlank() } ?: return TokenLoad(null, true)
    return TokenLoad(token, false)
}

fun encodeEnvelope(iv: ByteArray, data: ByteArray) = "$TOKEN_PREFIX${toHex(iv)}:${toHex(data)}"

fun decodeEnvelope(raw: String): Pair<ByteArray, ByteArray>? {
    val parts = raw.split(":")
    if (parts.size != 3 || parts[0] != TOKEN_SCHEME) return null
    val iv = fromHex(parts[1]) ?: return null
    val data = fromHex(parts[2]) ?: return null
    return if (iv.size == 12 && data.isNotEmpty()) iv to data else null
}

private fun toHex(bytes: ByteArray) = CharArray(bytes.size * 2) { i ->
    val b = bytes[i / 2].toInt()
    HEX[if (i % 2 == 0) (b shr 4) and 0xf else b and 0xf]
}.concatToString()

private fun fromHex(s: String): ByteArray? {
    if (s.isEmpty() || s.length % 2 != 0) return null
    return ByteArray(s.length / 2) { i ->
        val hi = Character.digit(s[i * 2], 16); val lo = Character.digit(s[i * 2 + 1], 16)
        if (hi < 0 || lo < 0) return null
        ((hi shl 4) or lo).toByte()
    }
}

/** AES-256-GCM pairing token cipher backed by AndroidKeyStore. */
class KeystoreTokenCipher {
    fun encrypt(plain: String): Pair<ByteArray, ByteArray>? = runCatching {
        val c = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, key()) }
        c.iv to c.doFinal(plain.toByteArray(Charsets.UTF_8))
    }.onFailure { warn("encrypt", it) }.getOrNull()

    fun decrypt(iv: ByteArray, data: ByteArray): String? = runCatching {
        val c = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, iv)) }
        String(c.doFinal(data), Charsets.UTF_8)
    }.onFailure { warn("decrypt", it) }.getOrNull()

    private fun key(): SecretKey {
        val ks = KeyStore.getInstance(PROVIDER).apply { load(null) }
        (ks.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER).apply {
            init(
                KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256).build(),
            )
        }.generateKey()
    }

    private fun warn(what: String, e: Throwable) = Log.w("KeystoreTokenCipher", "token vault: $what failed (${e.javaClass.simpleName})")

    private companion object {
        const val PROVIDER = "AndroidKeyStore"
        const val KEY_ALIAS = "pulpit-pairing-token"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
    }
}
