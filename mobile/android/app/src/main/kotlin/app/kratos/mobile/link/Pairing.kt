package app.kratos.mobile.link

import app.kratos.mobile.store.Paired
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

const val NOT_STORED = "This phone could not store the pairing securely. Make a new code on the PC and try again."

/**
 * One pairing at a time. It lives outside the screens, because a code works once: turning the phone
 * must not end it halfway. Call every method on the thread of [scope]; [adopt] runs there too, so a
 * cancel comes either before it, and nothing is stored, or after it, and the pairing is complete.
 */
class Pairing(
    private val scope: CoroutineScope,
    private val ask: suspend (PairingLink) -> Paired,
    private val seal: suspend (Paired) -> String,
    private val adopt: (Paired, String) -> Unit,
) {
    data class State(val link: PairingLink? = null, val busy: Boolean = false, val problem: String? = null, val done: Boolean = false)

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state
    private var job: Job? = null

    /** A code to confirm. Nothing is sent before [start]. */
    fun offer(link: PairingLink) { close(); _state.value = State(link) }

    fun close() { job?.cancel(); job = null; _state.value = State() }

    fun start() {
        val link = _state.value.link ?: return
        if (_state.value.busy) return
        _state.value = State(link, busy = true)
        job = scope.launch {
            val problem = try {
                val p = ask(link)
                val sealed = try {
                    seal(p)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    throw LinkException("store", NOT_STORED)
                }
                ensureActive()
                adopt(p, sealed)
                null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                (e as? LinkException)?.message ?: "Pairing did not finish. Try again."
            }
            ensureActive()
            _state.value = if (problem == null) State(done = true) else State(link, problem = problem)
        }
    }
}
