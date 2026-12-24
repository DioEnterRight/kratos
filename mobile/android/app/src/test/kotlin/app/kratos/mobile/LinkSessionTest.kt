package app.kratos.mobile

import app.kratos.mobile.link.B64
import app.kratos.mobile.link.Crypto
import app.kratos.mobile.link.FrameCipher
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.LinkOps
import app.kratos.mobile.link.LinkSession
import app.kratos.mobile.link.PairingLink
import app.kratos.mobile.link.PhoneHandshake
import app.kratos.mobile.link.moreTelling
import app.kratos.mobile.link.newLinkHttp
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The phone's end against a stand-in PC on loopback. */
class LinkSessionTest {
    private val server = MockWebServer()
    private val psk = ByteArray(32) { 7 }

    /** Counted down when the stand-in's end of the socket is gone. */
    private val hungUp = CountDownLatch(1)

    /** The server gives its sockets half a second to end and then fails the test: on a busy machine, wait for ours first. */
    @After fun stop() {
        hungUp.await(5, TimeUnit.SECONDS)
        server.close()
    }

    /** Answers the hello properly, then hands the test a sealed sender once the phone has authenticated. */
    private fun pc(hello: ((WebSocket) -> Unit)? = null, mode: String = "device", id: String = "d1", hangUp: Boolean = false, linked: (send: (ByteArray) -> Unit) -> Unit = {}) {
        val listener = object : WebSocketListener() {
            private var keys: FrameCipher? = null
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(1000, null) }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = hungUp.countDown()
            override fun onMessage(webSocket: WebSocket, text: String) {
                val m = JSONObject(text)
                if (m.optString("t") == "hello") {
                    if (hello != null) return hello(webSocket)
                    val eph = Crypto.newEphemeral()
                    val nonce = Crypto.random(16)
                    val phone = B64.dec(m.getString("epk"))
                    val th = Crypto.transcriptHash(mode, id, phone, B64.dec(m.getString("n")), eph.epk, nonce)
                    val k = Crypto.deriveKeys(psk, Crypto.ecdh(eph.priv, phone), th)
                    keys = FrameCipher(k.pcToPhone)
                    webSocket.send(JSONObject().put("t", "hello").put("v", 1).put("epk", B64.enc(eph.epk)).put("n", B64.enc(nonce)).put("mac", B64.enc(k.pcMac)).toString())
                } else {
                    linked { plain -> val f = keys!!.seal(plain); webSocket.send(f.toByteString(0, f.size)) }
                    if (hangUp) webSocket.close(1000, null)
                }
            }
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = hungUp.countDown()
        }
        server.enqueue(MockResponse.Builder().webSocketUpgrade(listener).build())
        server.start()
    }

    private fun session(handler: (JSONObject) -> Unit = {}) =
        LinkSession(newLinkHttp(), server.url("/link").toString(), PhoneHandshake("device", "d1", psk), handler).also { it.start() }

    @Test fun nothingIsHandledAfterClose() = runBlocking {
        pc { send -> repeat(3) { send("""{"t":"pong"}""".toByteArray()) } }
        val seen = AtomicInteger()
        var s: LinkSession? = null
        s = session { seen.incrementAndGet(); s!!.close() }
        withTimeout(10_000) { s.closed.await() }
        Thread.sleep(300)
        assertEquals(1, seen.get())
    }

    /** Reconnecting waits longer and longer unless the PC said something real; an error is not that. */
    @Test fun onlyARealMessageProvesTheLink() = runBlocking {
        pc { send -> send("{\"t\":\"error\",\"code\":\"busy\"}".toByteArray()) }
        val heard = CompletableDeferred<Unit>()
        val s = session { heard.complete(Unit) }
        withTimeout(10_000) { heard.await() }
        assertFalse(s.proven)
        s.close()
    }

    /** The PC says why it hangs up in a message that answers no question. */
    @Test fun aGoodbyeWithAReasonIsPassedOn() = runBlocking {
        pc(hangUp = true) { send -> send("{\"t\":\"error\",\"code\":\"busy\"}".toByteArray()) }
        val s = session()
        assertEquals("busy", withTimeout(10_000) { s.closed.await() }?.code)
    }

    /** A link this phone dropped by itself is not blamed on the PC. */
    @Test fun aCloseCanSayWhy() = runBlocking {
        pc()
        val s = session()
        withTimeout(10_000) { s.ready.await() }
        s.close(LinkException("net", "no network"))
        assertEquals("no network", s.closed.await()?.message)
    }

    @Test fun theReasonOfThePcThatAnsweredStands() {
        val away = LinkException("net", "away"); val unknown = LinkException("unknown", "pair again"); val closed = LinkException("closed", "closed")
        assertSame(unknown, moreTelling(away, unknown))
        assertSame(unknown, moreTelling(unknown, away))
        assertSame(unknown, moreTelling(unknown, LinkException("expired", "old")))
        assertSame(unknown, moreTelling(closed, unknown))
        assertSame(closed, moreTelling(closed, away))
    }

    @Test fun aRealMessageProvesTheLink() = runBlocking {
        pc { send -> send("{\"t\":\"state\"}".toByteArray()) }
        val heard = CompletableDeferred<Unit>()
        val s = session { heard.complete(Unit) }
        withTimeout(10_000) { heard.await() }
        assertTrue(s.proven)
        s.close()
    }

    @Test fun compressionIsNeverOffered() = runBlocking {
        pc()
        val s = session()
        withTimeout(10_000) { s.ready.await() }
        assertNull(server.takeRequest().headers["Sec-WebSocket-Extensions"])
        s.close()
    }

    /** The address was checked before the call; an answer must not move the phone to another one. */
    @Test fun aRedirectIsRefused() = runBlocking {
        MockWebServer().use { other ->
            other.start()
            server.enqueue(MockResponse.Builder().code(302).setHeader("Location", other.url("/link").toString()).build())
            server.start()
            hungUp.countDown()
            try { withTimeout(10_000) { session().ready.await() }; fail("followed") } catch (e: LinkException) { assertEquals("net", e.code) }
            assertEquals(1, server.requestCount)
            assertEquals(0, other.requestCount)
        }
    }

    /** Deep enough to overflow the stack of a reader that calls itself for every level. */
    @Test fun aDeeplyNestedMessageEndsTheLinkNotTheApp() = runBlocking {
        pc { send -> send(("{\"t\":" + "[".repeat(1_000_000)).toByteArray()) }
        val seen = AtomicInteger()
        val s = session { seen.incrementAndGet() }
        assertEquals("auth", withTimeout(10_000) { s.closed.await() }?.code)
        assertEquals(0, seen.get())
    }

    @Test fun aBrokenPairingAnswerIsAProblemNotACrash() = runBlocking {
        pc(mode = "pair", id = "p1") { send -> send("""{"t":"paired","id":"d1","key":"%"}""".toByteArray()) }
        val url = server.url("/link")
        val link = PairingLink("p1", psk, url.port, listOf(url.host), "PC")
        try { LinkOps.pair(newLinkHttp(), link, "Phone", "1"); fail("paired without a key") } catch (e: LinkException) { assertEquals("auth", e.code) }
    }

    @Test fun anOversizedHelloIsCutOff() = runBlocking {
        pc(hello = { it.send("x".repeat(200_000)) })
        val s = session()
        // "net": refused under OkHttp, before the message was ever put together
        try { withTimeout(10_000) { s.ready.await() }; fail() } catch (e: LinkException) { assertEquals("net", e.code) }
    }

    @Test fun anOversizedFrameEndsTheLink() = runBlocking {
        pc { send -> send(ByteArray(6 * 1024 * 1024) { 'a'.code.toByte() }) }
        val seen = AtomicInteger()
        val s = session { seen.incrementAndGet() }
        assertEquals("net", withTimeout(10_000) { s.closed.await() }?.code)
        assertEquals(0, seen.get())
    }
}
