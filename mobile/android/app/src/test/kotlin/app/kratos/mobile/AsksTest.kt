package app.kratos.mobile

import app.kratos.mobile.link.Asks
import app.kratos.mobile.link.LinkException
import app.kratos.mobile.ui.shrinkFor
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

class AsksTest {
    private val asks = Asks()

    @Test fun theAnswerFindsItsQuestion() = runBlocking {
        val sent = mutableListOf<Int>()
        val first = async { asks.ask(5_000) { sent.add(it) } }
        val second = async { asks.ask(5_000) { sent.add(it) } }
        while (sent.size < 2) kotlinx.coroutines.yield()
        asks.answer(JSONObject().put("id", sent[1]).put("text", "two"))
        asks.answer(JSONObject().put("id", sent[0]).put("text", "one"))
        asks.answer(JSONObject().put("id", 999).put("text", "nobody asked"))
        assertEquals("one", first.await().getString("text"))
        assertEquals("two", second.await().getString("text"))
        assertEquals(0, asks.size)
    }

    @Test fun aStoppedQuestionLeavesNothingBehind() = runBlocking {
        val sent = CompletableDeferred<Unit>()
        val job = launch { asks.ask(60_000) { sent.complete(Unit) } }
        sent.await()
        assertEquals(1, asks.size)
        job.cancelAndJoin()
        assertEquals(0, asks.size)
    }

    @Test fun lateUnsentAndDroppedQuestionsEndInWords() = runBlocking {
        try { asks.ask(20) { true }; fail("no answer came") } catch (e: LinkException) { assertEquals("The PC did not answer in time.", e.message) }
        try { asks.ask(5_000) { false }; fail("nothing was sent") } catch (e: LinkException) { assertEquals("net", e.code) }
        val sent = CompletableDeferred<Unit>()
        val open = async { try { asks.ask(5_000) { sent.complete(Unit) }; "answered" } catch (e: LinkException) { e.message } }
        sent.await()
        asks.drop()
        assertEquals("The link to the PC dropped.", open.await())
        assertEquals(0, asks.size)
    }

    @Test fun aHugePictureIsMadeSmallerBeforeItIsOpened() {
        assertEquals(1, shrinkFor(1280, 720))
        assertEquals(1, shrinkFor(3840, 2160))
        assertEquals(32, shrinkFor(65_535, 65_535))
        assertNull(shrinkFor(0, 720))
        assertNull(shrinkFor(-1, -1)) // what Android reports for bytes that are not a picture
    }
}
