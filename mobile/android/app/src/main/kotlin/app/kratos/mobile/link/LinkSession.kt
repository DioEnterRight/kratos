package app.kratos.mobile.link

import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONException
import org.json.JSONObject

private const val MAX_HELLO = 2048
const val UNREACHABLE = "Could not reach the PC. Check that both are on the same Wi-Fi."

fun newLinkHttp(): OkHttpClient = OkHttpClient.Builder()
    .connectTimeout(4, TimeUnit.SECONDS)
    .readTimeout(0, TimeUnit.MILLISECONDS)
    .writeTimeout(10, TimeUnit.SECONDS)
    .retryOnConnectionFailure(false)
    .build()

fun linkUrl(host: String, port: Int): String = "ws://${if (host.contains(':') && !host.startsWith("[")) "[$host]" else host}:$port/link"

/** One WebSocket connection: handshake, then sealed JSON frames. Pure JVM (OkHttp + org.json) so it is testable. */
class LinkSession(
    private val http: OkHttpClient,
    private val url: String,
    private val hs: PhoneHandshake,
    private val handler: (JSONObject) -> Unit = {},
) {
    /** Completes after the PC's mac verified and our auth was sent. Fails with [LinkException]. */
    val ready = CompletableDeferred<Unit>()
    /** Completes when the socket is gone (null = normal close). */
    val closed = CompletableDeferred<LinkException?>()

    @Volatile var lastRx: Long = System.nanoTime()
        private set
    @Volatile private var ch: Channel? = null
    /** The PC proved it knows the key; only then are its words its own. */
    val verified: Boolean get() = ch != null
    @Volatile private var ws: WebSocket? = null
    private val sendLock = Any()

    fun start() {
        val request = try {
            Request.Builder().url(url).build()
        } catch (e: IllegalArgumentException) {
            finish(LinkException("link", NOT_A_CODE))
            return
        }
        ws = http.newWebSocket(request, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                ws = webSocket
                lastRx = System.nanoTime()
                webSocket.send(hs.helloJson())
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                lastRx = System.nanoTime()
                if (ch != null) return // text frames after the handshake are ignored
                // a handshake is a few hundred bytes: anything big is not one, and is not parsed
                if (text.length > MAX_HELLO) return fail(LinkException("auth", linkErrorText("auth")))
                try {
                    val j = try { JSONObject(text) } catch (e: JSONException) { throw LinkException("version", linkErrorText("version")) }
                    val c = hs.complete(j)
                    ch = c
                    webSocket.send(hs.authJson(c))
                    ready.complete(Unit)
                } catch (e: LinkException) {
                    fail(e)
                } catch (e: Exception) {
                    fail(LinkException("auth", linkErrorText("auth")))
                }
            }

            override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                lastRx = System.nanoTime()
                val c = ch ?: return fail(LinkException("auth", linkErrorText("")))
                if (bytes.size > MAX_FRAME) return fail(LinkException("auth", linkErrorText("")))
                try {
                    val j = JSONObject(c.recv.openText(bytes.toByteArray()))
                    handler(j)
                } catch (e: LinkException) {
                    fail(e)
                } catch (e: Exception) {
                    fail(LinkException("auth", linkErrorText("")))
                }
            }

            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                webSocket.close(1000, null)
                finish(null)
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = finish(null)

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                fail(LinkException("net", UNREACHABLE))
            }
        })
    }

    private fun finish(e: LinkException?) {
        if (!ready.isCompleted) ready.completeExceptionally(e ?: LinkException("closed", "The PC closed the link."))
        closed.complete(e)
    }

    private fun fail(e: LinkException) {
        try { ws?.close(1008, "x") } catch (_: Exception) {}
        ws?.cancel()
        finish(e)
    }

    /** Seals and sends one plain JSON message. Returns false when the link is not ready. */
    fun send(plain: String): Boolean {
        val c = ch ?: return false
        val w = ws ?: return false
        val bytes = plain.toByteArray(Charsets.UTF_8)
        // checked before sealing: a skipped frame would leave the two counters out of step
        if (bytes.size + 16 > MAX_FRAME) return false
        synchronized(sendLock) {
            val frame = c.send.seal(bytes)
            return w.send(frame.toByteString(0, frame.size))
        }
    }

    fun close() {
        try { ws?.close(1000, null) } catch (_: Exception) {}
        finish(null)
    }

    fun silentForMs(): Long = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - lastRx)
}

class PairResult(val id: String, val key: ByteArray, val name: String, val host: String)

object LinkOps {
    /** Pairs with the PC from a pairing link, trying each host in order. Throws [LinkException]. */
    suspend fun pair(http: OkHttpClient, link: PairingLink, deviceName: String, appVersion: String): PairResult {
        var last: LinkException = LinkException("net", UNREACHABLE)
        for (host in link.hosts) {
            val got = CompletableDeferred<JSONObject>()
            val s = LinkSession(http, linkUrl(host, link.port), PhoneHandshake("pair", link.id, link.key)) { m ->
                if (m.optString("t") == "paired" || m.optString("t") == "error") got.complete(m)
            }
            s.closed.invokeOnCompletion { got.completeExceptionally(LinkException("net", "The PC closed the link.")) }
            s.start()
            try {
                withTimeout(10_000) { s.ready.await() }
                s.send(Msg.pair(deviceName, "android", appVersion))
                val m = withTimeout(10_000) { got.await() }
                if (m.optString("t") == "error") throw LinkException(m.optString("code", "error"), m.optString("text").ifBlank { linkErrorText(m.optString("code", "error")) })
                val key = B64.dec(m.getString("key"))
                val id = m.getString("id")
                if (key.size != 32 || id.isEmpty() || id.length > 64) throw LinkException("auth", linkErrorText("auth"))
                return PairResult(id, key, cleanName(m.optString("name"), link.name), host)
            } catch (e: LinkException) {
                // Only a PC that proved it holds the secret may end the search: anything else that
                // answers on one of the addresses must not stop the real PC from being tried.
                if (e.code != "net" && s.verified) throw e
                if (last.code == "net") last = e
            } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
                last = LinkException("net", UNREACHABLE)
            } finally {
                s.close()
            }
        }
        throw last
    }
}
