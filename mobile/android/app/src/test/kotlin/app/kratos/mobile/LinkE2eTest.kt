package app.kratos.mobile

import app.kratos.mobile.link.*
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.Assume.assumeTrue
import org.junit.Assert.*
import org.junit.Test

/** Runs only when KRATOS_LINK_URL holds a fresh kratos://pair?... link of a running PC-side link server. */
class LinkE2eTest {
    @Test fun pairThenEveryRequestAgainstTheRustServer() = runBlocking {
        val url = System.getenv("KRATOS_LINK_URL").orEmpty()
        assumeTrue("KRATOS_LINK_URL not set", url.isNotBlank())
        val link = PairingLinks.parse(url, loopback = true)!!
        val http = newLinkHttp()
        val r = LinkOps.pair(http, link, "CI phone", "0.0.0")
        assertEquals(32, r.key.size)

        val inbox = Channel<JSONObject>(Channel.UNLIMITED)
        val did = Channel<String>(Channel.UNLIMITED)
        lateinit var s: LinkSession
        s = LinkSession(http, linkUrl(r.host, link.port), PhoneHandshake("device", r.id, r.key)) { m ->
            if (m.optString("t") == "do") {
                s.send(Msg.did(m.optInt("id"), true, "87%", JSONObject().put("level", 87)))
                did.trySend(m.optString("op"))
            } else {
                inbox.trySend(m)
            }
        }
        s.start()
        withTimeout(10_000) { s.ready.await() }

        /** The next message of this type, skipping state pushes that arrive in between. */
        suspend fun next(type: String, match: (JSONObject) -> Boolean = { true }): JSONObject = withTimeout(20_000) {
            var m = inbox.receive()
            while (m.optString("t") != type || !match(m)) m = inbox.receive()
            m
        }

        assertTrue(s.send(Msg.hi("CI phone", "android", "0.0.0", ALL_DO_OPS)))
        val state = PcState.from(next("state"))
        assertEquals("idle", state.mode)
        assertTrue(state.screen)
        assertEquals("battery", withTimeout(20_000) { did.receive() })

        assertTrue(s.send(Msg.ask(1, "hello")))
        val reply = next("reply")
        assertEquals(1, reply.getInt("id"))
        assertTrue(reply.getString("text").contains("hello"))

        assertTrue(s.send(Msg.screen(2)))
        val jpeg = B64.stdDec(next("screen").getString("jpeg"))
        assertEquals(0xFF.toByte(), jpeg[0])
        assertEquals(0xD8.toByte(), jpeg[1])

        assertTrue(s.send(Msg.clipSet(3, "from the phone")))
        assertEquals(3, next("ok").getInt("id"))
        assertTrue(s.send(Msg.clipGet(4)))
        assertEquals("from the phone", next("clip").getString("text"))

        assertTrue(s.send(Msg.ping()))
        next("pong")
        assertTrue(s.send(Msg.hardStop()))
        next("state") { it.optBoolean("halted") }
        s.close()
    }
}
