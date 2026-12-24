package app.kratos.mobile

import app.kratos.mobile.link.HardStop
import app.kratos.mobile.link.StopOrder
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Test

class HardStopTest {
    private val sent = AtomicInteger()
    private val redials = AtomicInteger()
    private var linked = true
    private var clock = 0L
    private fun order(waitMs: Long) =
        HardStop(CoroutineScope(SupervisorJob() + Dispatchers.Default), { sent.incrementAndGet(); linked }, { redials.incrementAndGet() }, { clock }, waitMs, keepMs = 1_000)

    @Test fun withoutALinkThePersonHearsAtOnceAndItGoesOutFirstLater() {
        linked = false
        val h = order(60_000)
        h.give()
        assertEquals(StopOrder.Unheard, h.order.value)
        h.seen()
        linked = true
        h.online()
        assertEquals(2, sent.get())
        h.heard(halted = false)
        assertEquals(StopOrder.None, h.order.value)
        h.heard(halted = true)
        assertEquals(StopOrder.Heard, h.order.value)
        h.online() // confirmed: a PC that was released since must not be halted again
        assertEquals(2, sent.get())
    }

    /** The frame was taken by the socket, but the PC said nothing: that is not a stop. */
    @Test fun silenceIsNotAStop() = runBlocking {
        val h = order(50)
        h.give()
        assertEquals(StopOrder.Waiting, h.order.value)
        h.heard(halted = false)
        withTimeout(10_000) { h.order.first { it == StopOrder.Unheard } }
        withTimeout(10_000) { while (redials.get() == 0) delay(5) }
        h.online()
        assertEquals(2, sent.get())
    }

    @Test fun aConfirmedStopRaisesNoAlarm() = runBlocking {
        val h = order(100)
        h.give()
        h.heard(halted = true)
        delay(300)
        assertEquals(StopOrder.Heard, h.order.value)
        assertEquals(0, redials.get())
    }

    @Test fun aHaltNobodyOrderedHereIsNotAnnounced() {
        val h = order(60_000)
        h.heard(halted = true)
        assertEquals(StopOrder.None, h.order.value)
    }

    @Test fun oldAndWithdrawnOrdersAreNotSentAgain() {
        linked = false
        val h = order(60_000)
        h.give()
        clock = 1_000
        h.online()
        assertEquals(1, sent.get())
        h.give()
        h.withdraw()
        h.online()
        assertEquals(2, sent.get())
        assertEquals(StopOrder.None, h.order.value)
    }
}
