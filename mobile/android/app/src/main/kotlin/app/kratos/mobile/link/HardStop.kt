package app.kratos.mobile.link

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/** What the person sees of a hard stop: on its way, not confirmed, or confirmed by the PC itself. */
enum class StopOrder { None, Waiting, Unheard, Heard }

/**
 * A hard stop ordered from this phone. Only the PC's own word that it is halted counts; a frame that
 * was sent may still sit in the buffer of a dead link. Until that word comes the order is kept and
 * goes out first on every new link, for [keepMs], so a stop from long ago cannot halt a released PC.
 */
class HardStop(
    private val scope: CoroutineScope,
    private val send: () -> Boolean,
    /** Drops a link that said nothing, so a new one is opened. */
    private val redial: () -> Unit,
    private val now: () -> Long,
    private val waitMs: Long = 3_000,
    private val keepMs: Long = 10 * 60_000L,
) {
    private val _order = MutableStateFlow(StopOrder.None)
    val order: StateFlow<StopOrder> = _order
    @Volatile private var kept = false
    @Volatile private var givenAt = 0L
    private var watch: Job? = null

    fun give() {
        watch?.cancel()
        givenAt = now()
        _order.value = StopOrder.Waiting
        kept = true // last: from here on the PC's word counts
        if (!send()) { _order.compareAndSet(StopOrder.Waiting, StopOrder.Unheard); return }
        watch = scope.launch {
            delay(waitMs)
            if (_order.compareAndSet(StopOrder.Waiting, StopOrder.Unheard)) redial()
        }
    }

    /** A new link is up: an order the PC has not confirmed goes before anything else. */
    fun online() { if (kept && now() - givenAt < keepMs) send() }

    /** The PC said how it is. */
    fun heard(halted: Boolean) {
        if (!halted || !kept) return
        kept = false
        _order.value = StopOrder.Heard
    }

    /** The person has read it. An unconfirmed order is still kept. */
    fun seen() { _order.value = StopOrder.None }

    fun withdraw() { watch?.cancel(); kept = false; _order.value = StopOrder.None }
}
