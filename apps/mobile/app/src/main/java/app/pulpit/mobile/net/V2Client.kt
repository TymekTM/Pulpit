package app.pulpit.mobile.net

import app.pulpit.mobile.BuildConfig
import app.pulpit.mobile.R
import app.pulpit.mobile.proto.*
import app.pulpit.mobile.state.Plog
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import okhttp3.*
import java.net.InetAddress
import java.net.Socket
import java.util.concurrent.TimeUnit
import javax.net.SocketFactory

@Serializable
internal data class OutFrame<T>(
    val v: Int,
    val id: String,
    @SerialName("type") val type: String,
    val payload: T,
)

internal fun <T> encodeOutFrame(
    json: Json,
    id: String,
    type: String,
    ser: KSerializer<T>,
    payload: T,
): String = json.encodeToString(OutFrame.serializer(ser), OutFrame(V2.PROTOCOL, id, type, payload))

/** Disables Nagle's algorithm on every outgoing TCP socket so small tap/slider frames leave immediately. */
internal object NoDelaySocketFactory : SocketFactory() {
    private val delegate = getDefault()
    private fun configure(s: Socket): Socket = s.apply { runCatching { tcpNoDelay = true } }
    override fun createSocket(): Socket = configure(delegate.createSocket())
    override fun createSocket(host: String, port: Int): Socket = configure(delegate.createSocket(host, port))
    override fun createSocket(host: String, port: Int, localHost: InetAddress, localPort: Int): Socket =
        configure(delegate.createSocket(host, port, localHost, localPort))
    override fun createSocket(host: InetAddress, port: Int): Socket = configure(delegate.createSocket(host, port))
    override fun createSocket(address: InetAddress, port: Int, localAddress: InetAddress, localPort: Int): Socket =
        configure(delegate.createSocket(address, port, localAddress, localPort))
}

sealed class ConnState {
    data object Disconnected : ConnState()
    data class Connecting(val host: String, val port: Int) : ConnState()
    data class Connected(val host: String, val port: Int) : ConnState()
    data class Failed(val reason: String, val retryable: Boolean = true, val reasonRes: Int? = null, val reasonResArg: String? = null) : ConnState()
    data object ServerDown : ConnState()
}

fun ConnState.isTerminal() = this is ConnState.ServerDown || (this is ConnState.Failed && !retryable)

private val FATAL_INFO = mapOf(
    "pair-invalid" to ("invalid pairing code - generate a new one on the desktop" to R.string.main_error_pair_invalid),
    "pair-expired" to ("pairing code expired - generate a new one on the desktop" to R.string.main_error_pair_code_expired),
    "unauthorized" to ("device revoked on the desktop - pair again" to R.string.main_error_unauthorized),
    "outdated-client" to ("this app is too old for the desktop - update it" to R.string.main_error_outdated_client),
)

fun fatalReason(code: String) = FATAL_INFO[code]?.first ?: "the desktop refused the connection ($code)"
fun fatalReasonRes(code: String) = FATAL_INFO[code]?.second ?: R.string.main_error_refused
fun fatalReasonArg(code: String) = code.takeIf { it !in FATAL_INFO }
private fun fatalFailed(code: String) = ConnState.Failed(fatalReason(code), false, fatalReasonRes(code), fatalReasonArg(code))

internal fun failureState(httpCode: Int?, message: String?) =
    if (httpCode == 401) fatalFailed("unauthorized")
    else ConnState.Failed(message ?: "connection failed", reasonRes = if (message == null) R.string.main_error_connection_failed else null)

sealed class V2Event {
    data class WelcomeReady(val welcome: Welcome, val issuedToken: String?) : V2Event()
    data class Boards(val generation: Long, val boards: List<Board>) : V2Event()
    data class Delta(val generation: Long, val ops: List<BoardOp>) : V2Event()
    data class SwitchBoard(val boardId: Long) : V2Event()
    data class State(val values: Map<String, JsonElement>, val series: Map<String, List<Double>>) : V2Event()
    data class Patch(val changes: List<ChannelValue>) : V2Event()
    data class ServerError(val code: String, val message: String?) : V2Event()
    data class Acked(val requestId: String) : V2Event()
}

class V2Client(
    private val host: String, private val port: Int,
    private val token: String?, private val pairCode: String?, private val deviceName: String,
) {
    private val json = PULPIT_JSON
    private val _state = MutableStateFlow<ConnState>(ConnState.Connecting(host, port)); val state: StateFlow<ConnState> = _state
    private val _events = Channel<V2Event>(Channel.UNLIMITED); val events: ReceiveChannel<V2Event> = _events
    private var webSocket: WebSocket? = null
    private var requestCounter = 0

    fun connect() {
        val auth = when {
            !token.isNullOrBlank() -> "token=$token"
            !pairCode.isNullOrBlank() -> "pair=$pairCode"
            else -> { _state.value = ConnState.Failed("no token or pairing code", reasonRes = R.string.main_error_no_credentials); return }
        }
        addressError(host, port)?.let { inv ->
            Plog.w(TAG, "invalid address \"$host:$port\" - not connecting")
            _state.value = ConnState.Failed(inv.fallbackText(), false, inv.resId(), inv.resArg()); return
        }
        Plog.i(TAG, "connecting to ws://$host:$port/v2/ws"); _state.value = ConnState.Connecting(host, port)
        webSocket = runCatching { http.newWebSocket(Request.Builder().url("ws://$host:$port/v2/ws?$auth").build(), listener) }.getOrElse {
            Plog.w(TAG, "cannot build socket URL for \"$host:$port\": ${it.message}")
            _state.value = ConnState.Failed("invalid address: \"$host:$port\"", false, R.string.main_error_invalid_address, "\"$host:$port\""); null
        }
    }

    fun disconnect() { _events.close(); webSocket?.close(1000, "bye"); webSocket = null; _state.value = ConnState.Disconnected }
    fun tap(boardId: Long, tileId: Long) = sendInt(boardId, tileId, V2.INT_TAP)
    fun pressStart(boardId: Long, tileId: Long) = sendInt(boardId, tileId, V2.INT_PRESS_START)
    fun pressEnd(boardId: Long, tileId: Long) = sendInt(boardId, tileId, V2.INT_PRESS_END)
    fun slide(boardId: Long, tileId: Long, value: Float) = sendInt(boardId, tileId, V2.INT_SLIDE, InteractionArgs(value = value.toDouble()))
    fun gesture(boardId: Long, tileId: Long, name: String) = sendInt(boardId, tileId, name)

    private fun sendInt(boardId: Long, tileId: Long, interaction: String, args: InteractionArgs = InteractionArgs()) =
        send(V2.TYPE_INTERACTION, InteractionPayload.serializer(), InteractionPayload(boardId, tileId, interaction, args))

    private fun <T> send(type: String, ser: KSerializer<T>, payload: T) {
        val text = encodeOutFrame(json, "c${requestCounter++}", type, ser, payload)
        if (webSocket?.send(text) != true) Plog.w(TAG, "frame dropped, socket closed")
    }

    private fun setStateUnlessTerminal(st: ConnState) { if (!_state.value.isTerminal()) _state.value = st }

    private val listener = object : WebSocketListener() {
        override fun onOpen(ws: WebSocket, resp: Response) {
            Plog.i(TAG, "socket open, sending hello")
            send(V2.TYPE_HELLO, Hello.serializer(), Hello(CLIENT, VERSION, deviceName.ifBlank { null }, CLIENT_CAPABILITIES))
        }
        override fun onMessage(ws: WebSocket, text: String) {
            runCatching { handleFrame(text) }.onFailure { Plog.w(TAG, "bad frame (${it.javaClass.simpleName}: ${it.message}): ${text.take(256)}") }
        }
        override fun onClosed(ws: WebSocket, code: Int, reason: String) { Plog.i(TAG, "closed: $reason"); setStateUnlessTerminal(ConnState.Disconnected) }
        override fun onFailure(ws: WebSocket, t: Throwable, resp: Response?) { Plog.w(TAG, "failure: ${t.message} (http ${resp?.code})"); setStateUnlessTerminal(failureState(resp?.code, t.message)) }
    }

    private fun <T> dec(ser: KSerializer<T>, el: JsonElement) = json.decodeFromJsonElement(ser, el)

    private fun handleFrame(text: String) {
        val frame = json.decodeFromString(Frame.serializer(), text)
        if (frame.type == V2.TYPE_SERVER_SHUTDOWN) {
            Plog.i(TAG, "server is shutting down - standing down")
            _state.value = ConnState.ServerDown; webSocket?.close(1000, "server shutdown acknowledged"); return
        }
        val payload = frame.payload ?: return
        when (frame.type) {
            V2.TYPE_WELCOME -> dec(Welcome.serializer(), payload).let { _state.value = ConnState.Connected(host, port); _events.trySend(V2Event.WelcomeReady(it, it.token)) }
            V2.TYPE_BOARDS_SYNC -> dec(BoardsSync.serializer(), payload).let { _events.trySend(V2Event.Boards(it.generation, it.boards)) }
            V2.TYPE_BOARDS_DELTA -> {
                val d = dec(BoardsDelta.serializer(), payload)
                val ops = decodeDeltaOps(d.ops, json) ?: run { Plog.w(TAG, "rejected delta - reconnecting"); webSocket?.close(1000, "delta op rejected"); return }
                _events.trySend(V2Event.Delta(d.generation, ops))
            }
            V2.TYPE_BOARD_OPEN -> _events.trySend(V2Event.SwitchBoard(dec(BoardOpen.serializer(), payload).board))
            V2.TYPE_STATE_SYNC -> dec(StateSync.serializer(), payload).let { _events.trySend(V2Event.State(it.values, it.series)) }
            V2.TYPE_STATE_PATCH -> _events.trySend(V2Event.Patch(dec(StatePatch.serializer(), payload).changes))
            V2.TYPE_ERROR -> dec(ErrorPayload.serializer(), payload).let { e ->
                Plog.w(TAG, "server error: ${e.code} ${e.message.orEmpty()}")
                val fatal = e.code in FATAL_CODES
                if (fatal) setStateUnlessTerminal(fatalFailed(e.code))
                _events.trySend(V2Event.ServerError(e.code, e.message))
                if (fatal) webSocket?.close(1000, e.code)
            }
            else -> frame.ack?.let { _events.trySend(V2Event.Acked(it)) } ?: Plog.i(TAG, "ignored frame type ${frame.type}")
        }
    }

    companion object {
        private const val TAG = "V2Client"
        const val CLIENT = "pulpit-mobile"; val VERSION = BuildConfig.VERSION_NAME
        val FATAL_CODES = setOf("unauthorized", "pair-invalid", "pair-expired", "outdated-client", "too-large")
        val CLIENT_CAPABILITIES = listOf(
            "kinds:button", "kinds:toggle", "kinds:slider", "kinds:knob", "kinds:graph", "kinds:list",
            "series", "state.patch", "assets", "assets2",
            "gestures:long-press", "gestures:double-tap", "gestures:swipe-left", "gestures:swipe-right",
        )
        val http: OkHttpClient = OkHttpClient.Builder()
            .socketFactory(NoDelaySocketFactory)
            .connectTimeout(6, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .pingInterval(30L, TimeUnit.SECONDS)
            .build()
        val httpCalls: OkHttpClient = http.newBuilder().readTimeout(30, TimeUnit.SECONDS).pingInterval(0, TimeUnit.MILLISECONDS).build()
    }
}

fun displayText(value: JsonElement?): String? {
    val el = value ?: return null
    val obj = el as? JsonObject
    val text = (obj?.get("value") ?: el).contentOrNull() ?: return null
    return text + obj?.get("suffix")?.contentOrNull().orEmpty()
}

fun isActiveValue(value: JsonElement?): Boolean {
    val p = value as? JsonPrimitive ?: return false
    return if (p.isString) p.contentOrNull() in setOf("ON", "1") else p.booleanOrNull ?: false
}

fun numericValue(value: JsonElement?): Double? = (((value as? JsonObject)?.get("value") ?: value) as? JsonPrimitive)?.doubleOrNull
