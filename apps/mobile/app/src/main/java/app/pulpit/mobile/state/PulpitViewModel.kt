package app.pulpit.mobile.state

import android.app.Application
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Build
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
import kotlinx.serialization.json.JsonPrimitive
import okhttp3.Request
import java.io.File

data class ServerConfig(val host: String, val port: Int, val name: String, val token: String?)

class PulpitViewModel(app: Application) : AndroidViewModel(app) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val prefs = app.getSharedPreferences("pulpit", Context.MODE_PRIVATE)
    private val tokenCipher = KeystoreTokenCipher()
    private val cache = BoardCache(File(app.filesDir, "cache"))

    private val _config = MutableStateFlow(loadConfig()); val config: StateFlow<ServerConfig> = _config
    private val _hapticConfig = MutableStateFlow(
        HapticConfig.fromPreferences(prefs.getBoolean(HapticConfig.PREF_KEY_ENABLED, true), prefs.getString(HapticConfig.PREF_KEY_INTENSITY, HapticIntensity.Normal.name)),
    )
    val hapticConfig: StateFlow<HapticConfig> = _hapticConfig
    private val _connState = MutableStateFlow<ConnState>(ConnState.Disconnected); val connState: StateFlow<ConnState> = _connState
    private val _serverDown = MutableStateFlow(false); val serverDown: StateFlow<Boolean> = _serverDown
    private val _linkStandby = MutableStateFlow(false); val linkStandby: StateFlow<Boolean> = _linkStandby
    private val _menuOpen = MutableStateFlow(false); val menuOpen: StateFlow<Boolean> = _menuOpen
    private val _reconnectAttempt = MutableStateFlow(0); val reconnectAttempt: StateFlow<Int> = _reconnectAttempt
    private val _boards = MutableStateFlow<List<Board>>(emptyList()); val boards: StateFlow<List<Board>> = _boards
    private val _currentBoard = MutableStateFlow<Board?>(null); val currentBoard: StateFlow<Board?> = _currentBoard
    private val _deviceName = MutableStateFlow(""); val deviceName: StateFlow<String> = _deviceName
    private val _values = MutableStateFlow<Map<String, JsonElement>>(emptyMap()); val values: StateFlow<Map<String, JsonElement>> = _values
    private val _series = MutableStateFlow<Map<String, List<Double>>>(emptyMap()); val series: StateFlow<Map<String, List<Double>>> = _series
    private val _channelMeta = MutableStateFlow<Map<String, ChannelInfo>>(emptyMap()); val channelMeta: StateFlow<Map<String, ChannelInfo>> = _channelMeta
    private val _bitmaps = MutableStateFlow<Map<String, ImageBitmap>>(emptyMap()); val bitmaps: StateFlow<Map<String, ImageBitmap>> = _bitmaps

    data class PairRequestUi(val host: String, val port: Int, val code: String, val deviceName: String, val requestId: String)
    private val _pairRequest = MutableStateFlow<PairRequestUi?>(null); val pairRequest: StateFlow<PairRequestUi?> = _pairRequest

    private val assetFetches = mutableSetOf<String>()
    private val assetPermits = Semaphore(3)
    private val bitmapLru = BoundedLru<String, ImageBitmap>(BITMAP_BUDGET_BYTES) { it.width.toLong() * it.height * 4L }.apply { onEvict = { assetFetches.remove(it) } }

    @Volatile private var foreground = false
    private var client: V2Client? = null
    private var eventJob: Job? = null; private var reconnectJob: Job? = null
    private var standbyJob: Job? = null; private var pairPollJob: Job? = null
    private var reconnectAttempts = 0; private var pendingPairCode: String? = null
    private var seriesChannels: Set<String> = emptySet()

    init {
        if (!_config.value.token.isNullOrBlank()) { loadCacheIntoUi(); connect(); keepAlive(true) }
        scope.launch {
            while (true) {
                delay(30_000L)
                if (foreground && _serverDown.value) { Plog.i(TAG, "shutdown probe: trying the server again"); connect() }
            }
        }
    }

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

    private fun loadCacheIntoUi() {
        val snap = cache.load() ?: return
        Plog.i(TAG, "offline cache: ${snap.boards.size} boards restored")
        _boards.value = snap.boards.sortedBy { it.order }; _currentBoard.value = _boards.value.firstOrNull()
        _values.value = snap.values; _series.value = snap.series
        _channelMeta.value = snap.channels; seriesChannels = seriesChannelsOf(snap.channels)
    }

    private fun persistCache() {
        if (_boards.value.isEmpty()) return
        val payload = CachePayload(_boards.value, _values.value, _series.value, _channelMeta.value)
        scope.launch(Dispatchers.IO) { cache.save(payload) }
    }

    private fun keepAlive(start: Boolean) {
        val app = getApplication<Application>(); val intent = Intent(app, LinkService::class.java)
        if (!start) { runCatching { app.stopService(intent) }; return }
        LinkBus.status.value = linkStatus(_connState.value, _config.value.host)
        runCatching { if (Build.VERSION.SDK_INT >= 26) app.startForegroundService(intent) else app.startService(intent) }
            .onFailure { Plog.w(TAG, "keep-alive service refused to start: ${it.message}") }
    }

    fun ensureAsset(hash: String, maxDim: Int = ASSET_TILE_DIM, attempt: Int = 0) {
        if (hash in bitmapLru || !assetFetches.add(hash)) return
        val cfg = _config.value; val token = cfg.token ?: return
        scope.launch {
            val bitmap = withContext(Dispatchers.IO) { assetPermits.withPermit { fetchAsset(cfg, token, hash, maxDim) } }
            if (bitmap != null) { bitmapLru.put(hash, bitmap.asImageBitmap()); _bitmaps.value = bitmapLru.snapshot() }
            else if (attempt < 3) { delay(30_000L * (attempt + 1)); assetFetches.remove(hash); ensureAsset(hash, maxDim, attempt + 1) }
        }
    }

    private fun fetchAsset(cfg: ServerConfig, token: String, hash: String, maxDim: Int): Bitmap? = runCatching {
        val req = Request.Builder().url("http://${cfg.host}:${cfg.port}/assets/$hash?token=$token").build()
        V2Client.httpCalls.newCall(req).execute().use { resp ->
            val body = resp.body?.takeIf { resp.isSuccessful && it.contentLength() <= ASSET_MAX_BYTES } ?: return@use null
            val bytes = readAtMost(body.byteStream(), ASSET_MAX_BYTES.toInt()) ?: return@use null
            val b = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, b)
            val opts = BitmapFactory.Options().apply { inSampleSize = maxOf(b.outWidth / maxDim, b.outHeight / maxDim, 1) }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts)?.also { it.prepareToDraw() }
        }
    }.getOrNull()

    private fun loadConfig(): ServerConfig {
        val load = planTokenLoad(prefs.getString("token", null), tokenCipher::decrypt)
        if (load.rewrite) {
            Plog.i(TAG, if (load.token == null) "stored pairing token unreadable - re-pair" else "migrating plaintext token to keystore")
            storeToken(load.token)
        }
        return ServerConfig(prefs.getString("host", "") ?: "", prefs.getInt("port", 8500), prefs.getString("name", "") ?: "", load.token)
    }

    private fun storeToken(token: String?): Boolean {
        val env = token?.let { tokenCipher.encrypt(it)?.let { (iv, data) -> encodeEnvelope(iv, data) } }
        if (token != null && env == null) Plog.w(TAG, "token vault: encrypt failed - token not persisted")
        return prefs.edit().apply { if (env == null) remove("token") else putString("token", env) }.commit()
    }

    fun saveConfig(cfg: ServerConfig) {
        if (!storeToken(cfg.token)) Plog.w(TAG, "config write failed - pairing not persisted")
        if (!prefs.edit().putString("host", cfg.host).putInt("port", cfg.port).putString("name", cfg.name).commit()) Plog.w(TAG, "config write failed")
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
        _boards.value = emptyList(); _currentBoard.value = null
        _values.value = emptyMap(); _series.value = emptyMap(); _channelMeta.value = emptyMap(); seriesChannels = emptySet()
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
            seriesChannels = seriesChannelsOf(catalog); _channelMeta.value = catalog
            ev.issuedToken?.let { Plog.i(TAG, "paired, storing device token"); saveConfig(_config.value.copy(token = it)); keepAlive(true) }
            _deviceName.value = ev.welcome.device.name; pendingPairCode = null
        }
        is V2Event.Boards -> {
            _boards.value = ev.boards.sortedBy { it.order }
            val curId = _currentBoard.value?.id
            _currentBoard.value = _boards.value.firstOrNull { it.id == curId } ?: _boards.value.firstOrNull()
            persistCache()
        }
        is V2Event.Delta -> {
            _boards.value = applyBoardOps(_boards.value, ev.ops)
            _currentBoard.value?.id?.let { id -> _currentBoard.value = _boards.value.firstOrNull { it.id == id } ?: _boards.value.firstOrNull() }
        }
        is V2Event.SwitchBoard -> _currentBoard.value = _boards.value.firstOrNull { it.id == ev.boardId } ?: _currentBoard.value
        is V2Event.State -> { _values.value = ev.values; _series.value = ev.series; persistCache() }
        is V2Event.Patch -> {
            val values = _values.value.toMutableMap()
            var series: MutableMap<String, List<Double>>? = null
            for (change in ev.changes) {
                if (change.channel in seriesChannels) {
                    (change.value as? JsonPrimitive)?.content?.toDoubleOrNull()?.let { pt ->
                        val target = series ?: _series.value.toMutableMap().also { series = it }
                        target[change.channel] = ((target[change.channel] ?: emptyList()) + pt).takeLast(V2.SERIES_CAP)
                    }
                }
                values[change.channel] = change.value
            }
            _values.value = values; series?.let { _series.value = it }
        }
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
        const val ASSET_TILE_DIM = 512; const val ASSET_BG_DIM = 1280
        const val BITMAP_BUDGET_BYTES = 32L * 1024 * 1024; const val ASSET_MAX_BYTES = 10L * 1024 * 1024
    }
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
