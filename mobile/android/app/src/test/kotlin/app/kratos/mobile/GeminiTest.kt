package app.kratos.mobile

import app.kratos.mobile.brain.Gemini
import app.kratos.mobile.brain.Outcome
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.runBlocking
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Before
import org.junit.Test

/** What is sent to Google again, and what is not. */
class GeminiTest {
    private val server = MockWebServer()
    private val gemini by lazy { Gemini({ "key" }, { _, _ -> Outcome(true, "done") }, base = server.url("/").toString()) }

    @Before fun start() = server.start()
    @After fun stop() = server.close()

    private fun answer(delayMs: Long = 0) = server.enqueue(
        MockResponse.Builder().body("""{"candidates":[{"content":{"role":"model","parts":[{"text":"fine"}]}}]}""").headersDelay(delayMs, TimeUnit.MILLISECONDS).build(),
    )

    /** How many entries of the conversation the last question carried. */
    private fun sent(): Int {
        val r = server.takeRequest(10, TimeUnit.SECONDS)
        assertNotNull(r)
        return JSONObject(r!!.body!!.utf8()).getJSONArray("contents").length()
    }

    @Test fun aNewChatStartsFromNothing() = runBlocking {
        repeat(3) { answer() }
        gemini.ask("one", true)
        assertEquals(1, sent())
        gemini.ask("two", true)
        assertEquals(3, sent())
        gemini.forget()
        gemini.ask("three", true)
        assertEquals(1, sent())
    }

    @Test fun aStoppedQuestionLeavesNoTrace() = runBlocking {
        answer(delayMs = 500)
        val turn = async(Dispatchers.Default) { gemini.ask("stopped", true) }
        assertEquals(1, sent())
        turn.cancelAndJoin()
        answer()
        gemini.ask("next", true)
        assertEquals(1, sent())
    }

    @Test fun anAnswerThatOutlivedItsChatDoesNotComeBack() = runBlocking {
        answer(delayMs = 500)
        val turn = async(Dispatchers.Default) { gemini.ask("old", true) }
        assertEquals(1, sent())
        gemini.forget()
        assertEquals("fine", turn.await())
        answer()
        gemini.ask("next", true)
        assertEquals(1, sent())
    }
}
