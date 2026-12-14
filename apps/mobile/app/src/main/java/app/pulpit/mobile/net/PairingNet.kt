package app.pulpit.mobile.net

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import app.pulpit.mobile.R
import app.pulpit.mobile.proto.PULPIT_JSON
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody

sealed interface AddressError {
    data object BlankHost : AddressError
    data object BadPort : AddressError
    data class BadAddress(val host: String) : AddressError
}

/** Validates host:port using OkHttp's own URL parser so connect() never throws. */
fun addressError(host: String, port: Int): AddressError? {
    if (host.isBlank()) return AddressError.BlankHost
    if (port !in 1..65535) return AddressError.BadPort
    val url = "http://$host:$port/v2/ws".toHttpUrlOrNull()
    val typed = host.trim().removePrefix("[").removeSuffix("]")
    return if (url == null || !url.host.equals(typed, ignoreCase = true) || url.port != port) AddressError.BadAddress(host) else null
}

fun AddressError.fallbackText() = when (this) {
    is AddressError.BlankHost -> "enter the PC address"
    is AddressError.BadPort -> "port must be between 1 and 65535"
    is AddressError.BadAddress -> "\"$host\" is not a valid address"
}

fun AddressError.resId() = when (this) {
    is AddressError.BlankHost -> R.string.main_error_blank_host
    is AddressError.BadPort -> R.string.main_error_bad_port
    is AddressError.BadAddress -> R.string.main_error_bad_address
}

fun AddressError.resArg() = (this as? AddressError.BadAddress)?.host

@Serializable data class PairRequestCreated(val request_id: String, val code: String, val expires_in_secs: Long = 0)
@Serializable data class PairRequestStatus(val status: String)
@Serializable private data class PairRequestName(val name: String)
data class DiscoveredDesktop(val name: String, val host: String, val port: Int)
class PairRequestRejected(message: String, val resId: Int? = null, val resArg: String? = null) : Exception(message)

suspend fun createPairRequest(http: OkHttpClient, host: String, port: Int, name: String): PairRequestCreated = withContext(Dispatchers.IO) {
    val body = PULPIT_JSON.encodeToString(PairRequestName.serializer(), PairRequestName(name)).toRequestBody("application/json".toMediaType())
    http.newCall(Request.Builder().url("http://$host:$port/v2/pair-request").post(body).build()).execute().use { resp ->
        when {
            resp.code == 409 -> throw PairRequestRejected("another pairing is already in progress on the desktop - try again in a moment", R.string.main_error_pair_busy)
            !resp.isSuccessful -> throw PairRequestRejected("the desktop rejected the request (HTTP ${resp.code})", R.string.main_error_pair_http_rejected, "${resp.code}")
            else -> PULPIT_JSON.decodeFromString(PairRequestCreated.serializer(), resp.body?.string().orEmpty())
        }
    }
}

suspend fun pairRequestStatus(http: OkHttpClient, host: String, port: Int, id: String): String = withContext(Dispatchers.IO) {
    http.newCall(Request.Builder().url("http://$host:$port/v2/pair-request/$id").build()).execute().use { resp ->
        if (!resp.isSuccessful) "unknown"
        else PULPIT_JSON.decodeFromString(PairRequestStatus.serializer(), resp.body?.string().orEmpty()).status
    }
}

suspend fun cancelPairRequest(http: OkHttpClient, host: String, port: Int, id: String) {
    withContext(Dispatchers.IO) {
        runCatching { http.newCall(Request.Builder().url("http://$host:$port/v2/pair-request/$id").delete().build()).execute().use {} }
    }
}

/** Browses `_pulpit._tcp.` over mDNS and emits each resolved desktop once. */
@Suppress("DEPRECATION") // NsdManager.resolveService / host required for minSdk 24
class NsdDiscovery(context: Context, private val onFound: (DiscoveredDesktop) -> Unit) {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val resolved = mutableSetOf<String>()

    private val listener = object : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(serviceType: String) {}
        override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {}
        override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
        override fun onDiscoveryStopped(serviceType: String) {}
        override fun onServiceLost(serviceInfo: NsdServiceInfo) {}
        override fun onServiceFound(serviceInfo: NsdServiceInfo) {
            if (!serviceInfo.serviceType.orEmpty().startsWith("_pulpit")) return
            nsd?.resolveService(serviceInfo, object : NsdManager.ResolveListener {
                override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {}
                override fun onServiceResolved(info: NsdServiceInfo) {
                    val host = info.host?.hostAddress ?: return
                    if (resolved.add("${info.serviceName}@$host")) onFound(DiscoveredDesktop(info.serviceName, host, info.port))
                }
            })
        }
    }

    fun start() { runCatching { nsd?.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener) } }
    fun stop() { runCatching { nsd?.stopServiceDiscovery(listener) } }

    companion object { const val SERVICE_TYPE = "_pulpit._tcp." }
}
