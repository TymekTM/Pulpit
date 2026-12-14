package app.pulpit.mobile.net

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.*
import org.junit.Test

class NetTest {
    @Test
    fun connStateTerminalAndFailures() {
        assertTrue(ConnState.Failed("x").retryable)
        assertFalse(ConnState.Failed("x").isTerminal())
        assertTrue(ConnState.Failed("x", retryable = false).isTerminal())
        assertTrue(ConnState.ServerDown.isTerminal())
        for (st in listOf(ConnState.Disconnected, ConnState.Connecting("h", 1), ConnState.Connected("h", 1))) {
            assertFalse(st.isTerminal())
        }

        val unauth = failureState(401, "boom")
        assertFalse(unauth.retryable); assertEquals(fatalReason("unauthorized"), unauth.reason)
        assertEquals("timeout", failureState(null, "timeout").reason)
        assertTrue(failureState(null, "timeout").retryable)
        val generic = failureState(500, null)
        assertTrue(generic.retryable); assertEquals("connection failed", generic.reason)

        assertEquals("invalid pairing code - generate a new one on the desktop", fatalReason("pair-invalid"))
        assertEquals("pairing code expired - generate a new one on the desktop", fatalReason("pair-expired"))
        assertEquals("device revoked on the desktop - pair again", fatalReason("unauthorized"))
        assertTrue(fatalReason("too-large").contains("too-large"))
        for (code in V2Client.FATAL_CODES) assertTrue(fatalReason(code).isNotBlank())
    }

    @Test
    fun addressValidation() {
        for ((h, p) in listOf("192.168.1.2" to 8500, "127.0.0.1" to 1, "desktop" to 8500, "my-pc.local" to 80, "192.168.1.2" to 65535)) {
            assertNull("$h:$p", addressError(h, p))
        }
        for ((h, p) in listOf("my pc" to 8500, "192.168.1.2/x" to 8500, "" to 8500, "   " to 8500, "192.168.1.2" to 99999, "192.168.1.2" to 65536, "192.168.1.2" to 0)) {
            assertNotNull("$h:$p", addressError(h, p))
        }
    }

    @Test
    fun displayAndValueHelpers() {
        assertNull(displayText(null))
        assertEquals("ON", displayText(JsonPrimitive("ON")))
        assertEquals("19.6", displayText(Json.parseToJsonElement("19.6")))
        assertEquals("45.2%", displayText(Json.parseToJsonElement("""{"value":"45.2","suffix":"%"}""")))
        assertNull(displayText(Json.parseToJsonElement("""{"a":1}""")))

        for (v in listOf(JsonPrimitive("ON"), JsonPrimitive("1"), Json.parseToJsonElement("true"))) assertTrue(isActiveValue(v))
        for (v in listOf(JsonPrimitive("OFF"), Json.parseToJsonElement("false"), Json.parseToJsonElement("""{"value":"ON"}"""), null)) assertFalse(isActiveValue(v))

        assertEquals(3.5, numericValue(Json.parseToJsonElement("3.5"))!!, 1e-9)
        assertEquals(3.5, numericValue(Json.parseToJsonElement("""{"value":3.5}"""))!!, 1e-9)
        assertNull(numericValue(JsonPrimitive("idle"))); assertNull(numericValue(null))
    }
}
