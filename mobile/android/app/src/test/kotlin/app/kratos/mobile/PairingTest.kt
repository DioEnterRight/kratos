package app.kratos.mobile

import app.kratos.mobile.link.ALL_DO_OPS
import app.kratos.mobile.link.DEFAULT_DO_OPS
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.link.NOT_STORED
import app.kratos.mobile.link.Pairing
import app.kratos.mobile.link.PairingLink
import app.kratos.mobile.link.opsForNewPc
import app.kratos.mobile.link.samePc
import app.kratos.mobile.store.Paired
import java.security.ProviderException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PairingTest {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val code = PairingLink("p-1", ByteArray(32), 47815, listOf("192.168.1.20"), "Studio PC")
    private val pc = Paired("d-1", ByteArray(32), code.hosts, code.port, "Studio PC")
    private val adopted = mutableListOf<String>()
    private var asks = 0
    private fun pairing(ask: suspend () -> Paired = { pc }, seal: suspend () -> String = { "sealed" }) =
        Pairing(scope, { asks++; ask() }, { seal() }, { p, s -> adopted += p.id + " " + s }).also { it.offer(code) }

    /** The sheet says that the clipboard and links start switched off: true for every PC that was not here before. */
    @Test fun anotherPcStartsWithoutTheClipboardAndLinks() {
        val chosen = ALL_DO_OPS.toSet() - "ring"
        assertEquals(DEFAULT_DO_OPS - "ring", opsForNewPc(chosen))
        assertTrue(samePc(listOf("192.168.1.20"), 47815, listOf("192.168.1.20", "studio.local"), 47815))
        assertFalse(samePc(listOf("192.168.1.20", "192.168.1.66"), 47815, listOf("192.168.1.20"), 47815))
    }

    @Test fun nothingIsSentBeforeThePersonAgrees() {
        val p = pairing()
        assertEquals(0, asks)
        p.start()
        assertTrue(p.state.value.done)
        assertEquals(listOf("d-1 sealed"), adopted)
    }

    @Test fun aKeystoreThatRefusesIsAProblemNotACrash() {
        val p = pairing(seal = { throw ProviderException("Keystore operation failed") })
        p.start()
        assertEquals(NOT_STORED, p.state.value.problem)
        assertEquals(code, p.state.value.link)
        assertFalse(p.state.value.busy)
        assertTrue(adopted.isEmpty())
    }

    /** The Keystore cannot be interrupted: it finishes after the cancel, and still nothing may change. */
    @Test fun aCancelWhileStoringKeepsTheOldPc() {
        val gate = CompletableDeferred<Unit>()
        val p = pairing(seal = { withContext(NonCancellable) { gate.await() }; "sealed" })
        p.start()
        assertTrue(p.state.value.busy)
        p.close()
        gate.complete(Unit)
        assertTrue(adopted.isEmpty())
        assertEquals(Pairing.State(), p.state.value)
    }

    @Test fun aLateRefusalDoesNotReopenAClosedSheet() {
        val gate = CompletableDeferred<Unit>()
        val p = pairing(ask = { withContext(NonCancellable) { gate.await() }; throw LinkException("net", "gone") })
        p.start()
        p.close()
        gate.complete(Unit)
        assertEquals(Pairing.State(), p.state.value)
    }

    @Test fun aRefusalSaysWhyAndCanBeTriedAgain() {
        var refuse = true
        val p = pairing(ask = { if (refuse) throw LinkException("expired", "Make a new one.") else pc })
        p.start()
        assertEquals("Make a new one.", p.state.value.problem)
        refuse = false
        p.start()
        assertTrue(p.state.value.done)
    }

    @Test fun aCodeIsUsedOnce() {
        val gate = CompletableDeferred<Paired>()
        val p = pairing(ask = { gate.await() })
        p.start(); p.start()
        gate.complete(pc)
        assertEquals(1, asks)
        assertEquals(1, adopted.size)
    }
}
