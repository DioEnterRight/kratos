package app.kratos.mobile

import app.kratos.mobile.link.*
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.Assume.assumeTrue
import org.junit.Assert.*
import org.junit.Test

/** Runs only when KRATOS_LINK_URL holds a fresh kratos://pair?... link of a running PC-side link server. */
class LinkE2eTest {
    @Test fun pairReconnectHiAskDo() = runBlocking {
        val url = System.getenv("KRATOS_LINK_URL").orEmpty()
        assumeTrue("KRATOS_LINK_URL not set", url.isNotBlank())
        val link = PairingLinks.parse(url)!!
        val http = newLinkHttp()
        val r = LinkOps.pair(http, link, "CI phone", "0.0.0")
        assertEquals(32, r.key.size)

        val reply = CompletableDeferred<JSONObject>()
        val doMsg = CompletableDeferred<JSONObject>()
        lateinit var s: LinkSession
        s = LinkSession(http, linkUrl(r.host, link.port), PhoneHandshake("device", r.id, r.key)) { m ->
            when (m.optString("t")) {
                "reply" -> reply.complete(m)
                "do" -> { doMsg.complete(m); s.send(Msg.did(m.optInt("id"), true, "ok")) }
            }
        }
        s.start()
        withTimeout(10_000) { s.ready.await() }
        assertTrue(s.send(Msg.hi("CI phone", "android", "0.0.0", ALL_DO_OPS)))
        assertTrue(s.send(Msg.ask(1, "hello")))
        val a = withTimeout(30_000) { reply.await() }
        assertEquals(1, a.optInt("id"))
        val d = kotlinx.coroutines.withTimeoutOrNull(5_000) { doMsg.await() }
        if (d != null) assertTrue(d.optString("op").isNotEmpty())
        s.close()
    }
}
