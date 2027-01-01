package app.pulpit.mobile.state

import android.app.Application
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Build
import androidx.compose.runtime.State
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.lifecycle.AndroidViewModel
import app.pulpit.mobile.LinkService
import app.pulpit.mobile.R
import app.pulpit.mobile.net.*
import app.pulpit.mobile.proto.*
import app.pulpit.mobile.ui.HapticConfig
import app.pulpit.mobile.ui.HapticIntensity
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.serialization.json.JsonElement
import okhttp3.Request
import java.io.File

data class ServerConfig(val host: String, val port: Int, val name: String, val token: String?)

class PulpitViewModel(app: Application) : AndroidViewModel(app) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val prefs = app.getSharedPreferences("pulpit", Context.MODE_PRIVATE)
    private val tokenCipher = KeystoreTokenCipher()
    private val cache = BoardCache(File(app.filesDir, "cache"))
    private val assetDisk = AssetDiskCache(File(app.cacheDir, "assets"))

    private val _config = MutableStateFlow(ServerConfig("", DEFAULT_PORT, "", null)); val config: StateFlow<ServerConfig> = _config
    private val _ready = MutableStateFlow(false); val ready: StateFlow<Boolean> = _ready
    private val _hapticConfig = MutableStateFlow(HapticConfig.DEFAULT); val hapticConfig: StateFlow<HapticConfig> = _hapticConfig
    private val _connState = MutableStateFlow<ConnState>(ConnState.Disconnected); val connState: StateFlow<ConnState> = _connState
    private val _serverDown = MutableStateFlow(false); val serverDown: StateFlow<Boolean> = _serverDown
    private val _linkStandby = MutableStateFlow(false); val linkStandby: StateFlow<Boolean> = _linkStandby
    private val _menuOpen = MutableStateFlow(false); val menuOpen: StateFlow<Boolean> = _menuOpen
    private val _reconnectAttempt = MutableStateFlow(0); val reconnectAttempt: StateFlow<Int> = _reconnectAttempt
    private val _boards = MutableStateFlow<List<Board>>(emptyList()); val boards: StateFlow<List<Board>> = _boards
    private val _currentBoard = MutableStateFlow<Board?>(null); val currentBoard: StateFlow<Board?> = _currentBoard
    private val _deviceName = MutableStateFlow(""); val deviceName: StateFlow<String> = _deviceName
    private val channels = ChannelStore()
    private val _channelMeta = MutableStateFlow<Map<String, ChannelInfo>>(emptyMap()); val channelMeta: StateFlow<Map<String, ChannelInfo>> = _channelMeta
    private val _bitmaps = MutableStateFlow<Map<String, ImageBitmap>>(emptyMap()); val bitmaps: StateFlow<Map<String, ImageBitmap>> = _bitmaps

    data class PairRequestUi(val host: String, val port: Int, val code: String, val deviceName: String, val requestId: String)
    private val _pairRequest = MutableStateFlow<PairRequestUi?>(null); val pairRequest: StateFlow<PairRequestUi?> = _pairRequest

    /** A decoded asset with its real footprint, so the budget counts bytes instead of assuming four per pixel. */
    private class LoadedAsset(val image: ImageBitmap, val bytes: Long)

    private val assetFetches = mutableSetOf<String>()
    private val assetPermits = Semaphore(3)
    private val bitmapLru = BoundedLru<String, LoadedAsset>(BITMAP_BUDGET_BYTES) { it.bytes }

    /** Bumped on every (re)connect; tiles key their [ensureAsset] call on it so assets that gave up are retried. */
    private val _assetEpoch = MutableStateFlow(0); val assetEpoch: StateFlow<Int> = _assetEpoch

    @Volatile private var foreground = false
    private var client: V2Client? = null
    private var eventJob: Job? = null; private var reconnectJob: Job? = null
    private var standbyJob: Job? = null; private var pairPollJob: Job? = null
    private var persistJob: Job? = null; private var persistPending = false
    private var reconnectAttempts = 0; private var pendingPairCode: String? = null

    private class Boot(val config: ServerConfig, val haptics: HapticConfig, val cached: CachePayload?)

    init {
        scope.launch {
            // The first SharedPreferences read, the KeyStore decrypt and the cache parse all hit
            // disk. Running them here rather than in the constructor leaves the first frame free.
            val boot = withContext(Dispatchers.IO) {
                val cfg = loadConfig()
                Boot(
                    cfg,
                    HapticConfig.fromPreferences(prefs.getBoolean(HapticConfig.PREF_KEY_ENABLED, true), prefs.getString(HapticConfig.PREF_KEY_INTENSITY, HapticIntensity.Normal.name)),
                    if (!cfg.token.isNullOrBlank()) cache.load() else null,
                )
            }
            _config.value = boot.config; _hapticConfig.value = boot.haptics
            if (!boot.config.token.isNullOrBlank()) boot.cached?.let(::showCache)
            _ready.value = true
            if (!boot.config.token.isNullOrBlank()) { connect(); keepAlive(true) }
        }
        scope.launch {
            while (true) {
                delay(30_000L)
                if (foreground && _serverDown.value) { Plog.i(TAG, "shutdown probe: trying the server again"); connect() }
            }
        }
    }

    /** The live value of channel [ch]; reading it in composition recomposes only on that channel's change. */
    fun channelValue(ch: String): State<JsonElement?> = channels.value(ch)
    /** The series of channel [ch]; its [SeriesFeed.version] changes on every appended point. */
    fun channelSeries(ch: String): SeriesFeed = channels.series(ch)

    override fun onCleared() { disconnect(); scope.cancel() }
    private fun setFailed(msg: String, resId: Int, retryable: Boolean = false, arg: String? = null) { _connState.value = ConnState.Failed(msg, retryable, resId, arg) }
    fun setHapticsEnabled(enabled: Boolean) { _hapticConfig.value = _hapticConfig.value.copy(enabled = enabled); prefs.edit().putBoolean(HapticConfig.PREF_KEY_ENABLED, enabled).apply() }
    fun setHapticIntensity(intensity: HapticIntensity) { _hapticConfig.value = _hapticConfig.value.copy(intensity = intensity); prefs.edit().putString(HapticConfig.PREF_KEY_INTENSITY, intensity.name).apply() }

    fun startPairRequest(host: String, port: Int, deviceName: String) {
        if (_pairRequest.value != null) return
        pairPollJob = scope.launch {
            try {
                val created = createPairRequest(V2Client.httpCalls, host, port, deviceName)
                _pairRequest.value = PairRequestUi(host, port, created.code, deviceName, created.request_id)
                pollPairDecision(host, port, created.request_id, created.expires_in_secs)
            } catch (e: Exception) {
                _pairRequest.value = null; val rej = e as? PairRequestRejected
                setFailed(e.message ?: "pairing request failed", rej?.resId ?: R.string.main_error_pair_request_failed, arg = rej?.resArg)
            }
        }
    }

    fun cancelPairRequest() {
        _pairRequest.value?.let { cur -> scope.launch { cancelPairRequest(V2Client.httpCalls, cur.host, cur.port, cur.requestId) } }
        pairPollJob?.cancel(); pairPollJob = null; _pairRequest.value = null
    }

    private suspend fun pollPairDecision(host: String, port: Int, id: String, ttlSecs: Long) {
        val decision = pollPairDecisionLoop(
            System.currentTimeMillis() + (ttlSecs + 5) * 1000, System::currentTimeMillis, { delay(2000) },
            { _pairRequest.value != null }, { pairRequestStatus(V2Client.httpCalls, host, port, id) },
        )
        when (decision) {
            "approved" -> _pairRequest.value?.let { ui ->
                _pairRequest.value = null
                withContext(Dispatchers.Main.immediate) { saveConfig(_config.value.copy(host = ui.host, port = ui.port, name = ui.deviceName)); connectWithPairCode(ui.code) }
            }
            "rejected" -> { _pairRequest.value = null; setFailed("the desktop rejected the pairing", R.string.main_error_pair_rejected) }
            "expired" -> { _pairRequest.value = null; setFailed("the request expired - start pairing again", R.string.main_error_pair_decision_expired) }
            null -> if (_pairRequest.value != null) { _pairRequest.value = null; setFailed("the desktop did not answer in time", R.string.main_error_pair_timeout) }
        }
    }

    private fun showCache(snap: CachePayload) {
        Plog.i(TAG, "offline cache: ${snap.boards.size} boards restored")
        _boards.value = snap.boards.sortedBy { it.order }; _currentBoard.value = _boards.value.firstOrNull()
        channels.replace(snap.values, snap.series)
        _channelMeta.value = snap.channels; channels.seriesChannels = seriesChannelsOf(snap.channels)
    }

    /** At most one write per [PERSIST_COALESCE_MS], always carrying the latest state. */
    private fun schedulePersist() {
        persistPending = true
        if (persistJob?.isActive == true) return
        persistJob = scope.launch {
            delay(PERSIST_COALESCE_MS); persistJob = null
            if (persistPending) { persistPending = false; persistCache() }
        }
    }

    private fun persistCache() {
        if (_boards.value.isEmpty()) return
        val payload = CachePayload(_boards.value, channels.valueSnapshot(), channels.seriesSnapshot(), _channelMeta.value)
        scope.launch(Dispatchers.IO) { cache.save(payload) }
    }

    private fun keepAlive(start: Boolean) {
        val app = getApplication<Application>(); val intent = Intent(app, LinkService::class.java)
        if (!start) { runCatching { app.stopService(intent) }; return }
        LinkBus.status.value = linkStatus(_connState.value, _config.value.host)
        runCatching { if (Build.VERSION.SDK_INT >= 26) app.startForegroundService(intent) else app.startService(intent) }
            .onFailure { Plog.w(TAG, "keep-alive service refused to start: ${it.message}") }
    }

    /**
     * Makes sure the asset [hash] is decoded and cached for display. Already-cached assets
     * only get their recency refreshed; otherwise a fetch runs at most once per hash at a
     * time. A fetch that keeps failing gives up after [ASSET_MAX_ATTEMPTS] retries and
     * releases the hash, so a reconnect (see [assetEpoch]) or a recomposition can retry it.
     */
    fun ensureAsset(hash: String, maxDim: Int = ASSET_TILE_DIM, attempt: Int = 0) {
        if (bitmapLru[hash] != null) return // cached; the lookup also marks it recently displayed
        if (_config.value.token == null) return // nothing to fetch with - do not latch the hash
        if (!assetFetches.add(hash)) return // already in flight
        scope.launch {
            try {
                var tries = attempt
                while (true) {
                    val cfg = _config.value; val token = cfg.token ?: return@launch
                    val bitmap = withContext(Dispatchers.IO) { assetPermits.withPermit { fetchAsset(cfg, token, hash, maxDim) } }
                    if (bitmap != null) { publishBitmap(hash, bitmap); return@launch }
                    if (++tries > ASSET_MAX_ATTEMPTS) { Plog.w(TAG, "asset $hash: giving up after $tries failed attempts"); return@launch }
                    // Back off, but wake early on a reconnect so a fresh connection retries at once.
                    val since = _assetEpoch.value
                    withTimeoutOrNull(ASSET_RETRY_BASE_MS * tries) { _assetEpoch.first { it != since } }
                }
            } finally {
                assetFetches.remove(hash)
            }
        }
    }

    private fun publishBitmap(hash: String, bitmap: Bitmap) {
        bitmapLru.put(hash, LoadedAsset(bitmap.asImageBitmap(), bitmap.allocationByteCount.toLong()))
        _bitmaps.value = bitmapLru.snapshot().mapValues { it.value.image }
    }

    private fun fetchAsset(cfg: ServerConfig, token: String, hash: String, maxDim: Int): Bitmap? = runCatching {
        val file = assetDisk.get(hash) ?: downloadAsset(cfg, token, hash) ?: return@runCatching null
        decodeAsset(file, maxDim)
    }.getOrNull()

    /** Streams the asset straight into the disk cache; the bytes never pass through the heap. */
    private fun downloadAsset(cfg: ServerConfig, token: String, hash: String): File? = runCatching {
        val req = Request.Builder().url("http://${cfg.host}:${cfg.port}/assets/$hash?token=$token").build()
        V2Client.httpCalls.newCall(req).execute().use { resp ->
            val body = resp.body?.takeIf { resp.isSuccessful && it.contentLength() <= ASSET_MAX_BYTES } ?: return@use null
            assetDisk.putStream(hash, body.byteStream(), ASSET_MAX_BYTES)
        }
    }.getOrNull()

    /** Decodes [file] to fit [maxDim] without over-subsampling into blurry bitmaps. Opaque JPEGs use RGB_565; PNG/WebP keep alpha. */
    private fun decodeAsset(file: File, maxDim: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        val plan = computeDecodePlan(bounds.outWidth, bounds.outHeight, maxDim)
        val opts = BitmapFactory.Options().apply {
            inSampleSize = plan.inSampleSize
            if (plan.inDensity > 0) {
                inScaled = true
                inDensity = plan.inDensity
                inTargetDensity = plan.inTargetDensity
            }
            if (bounds.outMimeType == "image/jpeg") inPreferredConfig = Bitmap.Config.RGB_565
        }
        val bitmap = BitmapFactory.decodeFile(file.path, opts)
        if (bitmap == null) file.delete() // unreadable or corrupt: drop it so the next attempt downloads again
        return bitmap?.also { it.prepareToDraw() }
    }

    private fun loadConfig(): ServerConfig {
        val load = planTokenLoad(prefs.getString("token", null), tokenCipher::decrypt)
        if (load.rewrite) {
            Plog.i(TAG, if (load.token == null) "stored pairing token unreadable - re-pair" else "migrating plaintext token to keystore")
            storeToken(load.token)
        }
        return ServerConfig(prefs.getString("host", "") ?: "", prefs.getInt("port", DEFAULT_PORT), prefs.getString("name", "") ?: "", load.token)
    }

    /** Persists [token] asynchronously; false only when a non-null token could not be encrypted. */
    private fun storeToken(token: String?): Boolean {
        val env = token?.let { tokenCipher.encrypt(it)?.let { (iv, data) -> encodeEnvelope(iv, data) } }
        if (token != null && env == null) Plog.w(TAG, "token vault: encrypt failed - token not persisted")
        prefs.edit().apply { if (env == null) remove("token") else putString("token", env) }.apply()
        return token == null || env != null
    }

    fun saveConfig(cfg: ServerConfig) {
        if (!storeToken(cfg.token)) Plog.w(TAG, "config write failed - pairing not persisted")
        prefs.edit().putString("host", cfg.host).putInt("port", cfg.port).putString("name", cfg.name).apply()
        _config.value = cfg
    }

    fun openMenu() { _menuOpen.value = true; _serverDown.value = false; disarmStandby(); disconnect() }
    fun connect() {
        _menuOpen.value = false
        val token = _config.value.token
        if (token.isNullOrBlank()) { setFailed("device not paired - enter a pairing code", R.string.main_error_not_paired, true); return }
        openClient(token, null)
    }
    fun connectWithPairCode(code: String) { pendingPairCode = code.trim().uppercase(); openClient(null, pendingPairCode) }

    private fun openClient(token: String?, pairCode: String?) {
        disconnect(); val cfg = _config.value
        V2Client(cfg.host, cfg.port, token, pairCode, cfg.name).also { client = it; observeEvents(it); it.connect() }
    }

    fun disconnect() {
        reconnectJob?.cancel(); reconnectJob = null; eventJob?.cancel()
        client?.disconnect(); client = null; pendingPairCode = null; _connState.value = ConnState.Disconnected
    }

    fun forgetPairing() {
        _menuOpen.value = false; cancelPairRequest(); saveConfig(_config.value.copy(token = null)); keepAlive(false)
        disconnect(); cache.clear()
        persistJob?.cancel(); persistJob = null; persistPending = false
        _boards.value = emptyList(); _currentBoard.value = null
        channels.clear(); channels.seriesChannels = emptySet(); _channelMeta.value = emptyMap()
        bitmapLru.clear(); _bitmaps.value = emptyMap(); assetFetches.clear()
    }

    fun reconnectFromShutdown() { _serverDown.value = false; reconnectAttempts = 1; _reconnectAttempt.value = 1; connect() }

    fun onAppForeground() {
        foreground = true; _linkStandby.value = false
        if (!_config.value.token.isNullOrBlank() && !_menuOpen.value && reconnectJob?.isActive != true) {
            val st = _connState.value
            if (client == null || st is ConnState.Disconnected || (st is ConnState.Failed && st.retryable)) {
                if (!_serverDown.value) { reconnectAttempts = 0; _reconnectAttempt.value = 0 }
                connect()
            }
        }
        if (_connState.value !is ConnState.Connected) armStandby()
    }

    fun onAppBackground() {
        foreground = false; standbyJob?.cancel(); standbyJob = null
        val refused = (_connState.value as? ConnState.Failed)?.retryable == false
        if (refused || pendingPairCode != null) return
        if (!closesLinkOnBackground(LinkBus.keepLinkInBackground.value, refused, false)) { Plog.i(TAG, "background - keep-alive holds link"); return }
        Plog.i(TAG, "background - closing link"); disconnect()
    }

    private fun observeEvents(client: V2Client) {
        eventJob = scope.launch {
            launch {
                client.state.collect { st ->
                    _connState.value = st; LinkBus.status.value = linkStatus(st, _config.value.host)
                    when (st) {
                        is ConnState.Connected -> { reconnectAttempts = 0; _reconnectAttempt.value = 0; _serverDown.value = false; disarmStandby() }
                        is ConnState.ServerDown -> { Plog.i(TAG, "server shutdown - retry suspended"); _serverDown.value = true }
                        is ConnState.Failed -> { armStandby(); if (!st.retryable) pendingPairCode = null else if (!_serverDown.value) scheduleReconnect() }
                        is ConnState.Disconnected -> { armStandby(); if (!_serverDown.value) scheduleReconnect() }
                        is ConnState.Connecting -> armStandby()
                    }
                }
            }
            launch { for (ev in client.events) handleEvent(ev) }
        }
    }

    private fun handleEvent(ev: V2Event) = when (ev) {
        is V2Event.WelcomeReady -> {
            val catalog = mergeChannelMeta(ev.welcome.channels, _channelMeta.value)
            channels.seriesChannels = seriesChannelsOf(catalog); _channelMeta.value = catalog
            _assetEpoch.value++ // every displayed asset re-runs ensureAsset: the failed ones get a fresh attempt
            ev.issuedToken?.let { Plog.i(TAG, "paired, storing device token"); saveConfig(_config.value.copy(token = it)); keepAlive(true) }
            _deviceName.value = ev.welcome.device.name; pendingPairCode = null
        }
        is V2Event.Boards -> {
            _boards.value = ev.boards.sortedBy { it.order }
            val curId = _currentBoard.value?.id
            _currentBoard.value = _boards.value.firstOrNull { it.id == curId } ?: _boards.value.firstOrNull()
            schedulePersist()
        }
        is V2Event.Delta -> {
            _boards.value = applyBoardOps(_boards.value, ev.ops)
            _currentBoard.value?.id?.let { id -> _currentBoard.value = _boards.value.firstOrNull { it.id == id } ?: _boards.value.firstOrNull() }
        }
        is V2Event.SwitchBoard -> _currentBoard.value = _boards.value.firstOrNull { it.id == ev.boardId } ?: _currentBoard.value
        is V2Event.State -> { channels.replace(ev.values, ev.series); schedulePersist() }
        is V2Event.Patch -> channels.patch(ev.changes)
        is V2Event.ServerError -> Plog.w(TAG, "server error: ${ev.code} ${ev.message.orEmpty()}")
        is V2Event.Acked -> Unit
    }

    private fun scheduleReconnect() {
        if (_config.value.token.isNullOrBlank()) {
            if (pendingPairCode != null) { pendingPairCode = null; setFailed("pairing failed - generate a new code on the desktop", R.string.main_error_pairing_failed) }
            return
        }
        if (reconnectJob?.isActive == true) return
        _reconnectAttempt.value = ++reconnectAttempts
        reconnectJob = scope.launch {
            delay(reconnectAttempts.coerceAtMost(6) * 2_000L); reconnectJob = null
            if (_serverDown.value || !foreground) return@launch
            val st = _connState.value
            if ((st is ConnState.Failed && st.retryable) || st is ConnState.Disconnected) { Plog.i(TAG, "reconnect attempt $reconnectAttempts"); connect() }
        }
    }

    private fun armStandby() {
        if (!foreground || _linkStandby.value || standbyJob?.isActive == true) return
        standbyJob = scope.launch { delay(LINK_STANDBY_MS); standbyJob = null; Plog.i(TAG, "standby - letting screen sleep"); _linkStandby.value = true }
    }
    private fun disarmStandby() { standbyJob?.cancel(); standbyJob = null; _linkStandby.value = false }

    fun pressStart(boardId: Long, tile: Tile) { if (tile.interacts(V2.INT_PRESS_START)) client?.pressStart(boardId, tile.id) }
    fun pressEnd(boardId: Long, tile: Tile) { when { tile.interacts(V2.INT_PRESS_END) -> client?.pressEnd(boardId, tile.id); tile.interacts(V2.INT_TAP) -> client?.tap(boardId, tile.id) } }
    fun slider(boardId: Long, tile: Tile, value: Float) { if (tile.interacts(V2.INT_SLIDE)) client?.slide(boardId, tile.id, value) }
    fun gesture(boardId: Long, tile: Tile, name: String) { if (tile.interacts(name)) client?.gesture(boardId, tile.id, name) }
    fun selectBoard(board: Board) { _currentBoard.value = board }

    companion object {
        private const val TAG = "PulpitViewModel"
        private const val DEFAULT_PORT = 8500
        const val ASSET_TILE_DIM = 512; const val ASSET_BG_DIM = 1280
        const val BITMAP_BUDGET_BYTES = 32L * 1024 * 1024; const val ASSET_MAX_BYTES = 10L * 1024 * 1024
        const val ASSET_MAX_ATTEMPTS = 3; const val ASSET_RETRY_BASE_MS = 30_000L
        const val PERSIST_COALESCE_MS = 500L
    }
}

internal data class DecodePlan(val inSampleSize: Int, val inDensity: Int = 0, val inTargetDensity: Int = 0)

/**
 * Picks the largest power-of-two `inSampleSize` whose subsampled largest side stays `>= maxDim`,
 * then uses `inDensity`/`inTargetDensity` to scale down to exact [maxDim] when needed.
 * That avoids both the old 4 MB/14 MB unscaled decodes (e.g. 1023px icon, 2500px wallpaper)
 * and blurry half-size decodes (e.g. 1920x1080 -> 960x540 or 600px -> 300px).
 */
internal fun computeDecodePlan(outWidth: Int, outHeight: Int, maxDim: Int): DecodePlan {
    if (outWidth <= 0 || outHeight <= 0 || maxDim <= 0) return DecodePlan(1)
    val largest = maxOf(outWidth, outHeight)
    if (largest <= maxDim) return DecodePlan(1)
    var sample = 1
    while (largest / (sample * 2) >= maxDim) sample *= 2
    val sampledLargest = largest / sample
    return if (sampledLargest > maxDim) DecodePlan(sample, sampledLargest, maxDim) else DecodePlan(sample)
}

internal suspend fun pollPairDecisionLoop(
    deadlineMs: Long, now: () -> Long, sleep: suspend () -> Unit, stillWaiting: () -> Boolean, poll: suspend () -> String,
): String? {
    while (now() < deadlineMs) {
        sleep(); if (!stillWaiting()) return null
        val status = try { poll() } catch (_: Exception) { continue }
        if (status in setOf("approved", "rejected", "expired")) return status
    }
    return null
}
