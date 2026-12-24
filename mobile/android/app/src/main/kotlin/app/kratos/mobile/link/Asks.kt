package app.kratos.mobile.link

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.withTimeout
import org.json.JSONObject

/** Questions that wait for the PC. Each one leaves when it is answered, stopped or too late, so none pile up. */
internal class Asks {
    private val ids = AtomicInteger(1)
    private val waiting = ConcurrentHashMap<Int, CompletableDeferred<JSONObject>>()
    val size: Int get() = waiting.size

    /** Sends one question under a fresh id and waits for the message that carries the same id. */
    suspend fun ask(timeoutMs: Long, send: (Int) -> Boolean): JSONObject {
        val id = ids.getAndIncrement()
        val answer = CompletableDeferred<JSONObject>()
        waiting[id] = answer
        try {
            if (!send(id)) throw LinkException("net", "Your PC is not reachable right now.")
            return withTimeout(timeoutMs) { answer.await() }
        } catch (e: TimeoutCancellationException) {
            throw LinkException("net", "The PC did not answer in time.")
        } finally {
            waiting.remove(id)
        }
    }

    fun answer(m: JSONObject) { if (m.has("id")) waiting.remove(m.optInt("id"))?.complete(m) }

    /** The link is gone: nobody will answer these. */
    fun drop() {
        for (id in waiting.keys.toList()) waiting.remove(id)?.completeExceptionally(LinkException("net", "The link to the PC dropped."))
    }
}
