package app.kratos.mobile.brain

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** The message is shown to the person as it is: plain words, no codes. */
class GeminiException(message: String) : Exception(message)

private class ModelGone : Exception()

/** Minimal Gemini REST chat with function calling. The key is sent in a header, never in the URL, never logged. */
class Gemini(
    private val keyProvider: () -> String?,
    private val exec: (String, JSONObject) -> Outcome,
    private val hasKey: () -> Boolean = { keyProvider() != null },
    private val http: OkHttpClient = OkHttpClient.Builder().callTimeout(40, TimeUnit.SECONDS).build(),
    private val base: String = "https://generativelanguage.googleapis.com/v1beta/models/",
) : Mind {
    override val ready: Boolean get() = hasKey()

    /** Committed turns only. A turn works on a copy, so a stopped or failed one leaves no trace. */
    @Volatile private var history = JSONArray()

    /** A new conversation, or a new key: nothing said before goes to Google again. */
    override fun forget() = synchronized(this) { history = JSONArray() }

    /** The rolling Flash alias; a pinned GA model covers the day the alias is withdrawn. */
    private var models = listOf("gemini-flash-latest", "gemini-3.8-flash")

    companion object {
        const val SYSTEM = "You are KRATOS, a calm, brief phone assistant. Answer in one or two short plain sentences, without " +
            "markdown, emoji or exclamation marks, in the user's language (English, Hindi or Hinglish). Use the functions to act " +
            "on the phone and never claim an action worked unless the function result says so. You cannot place calls, read " +
            "contacts, or send messages."

        private fun fn(name: String, desc: String, props: JSONObject = JSONObject(), req: List<String> = emptyList()): JSONObject {
            val o = JSONObject().put("name", name).put("description", desc)
            if (props.length() > 0) o.put("parameters", JSONObject().put("type", "object").put("properties", props).put("required", JSONArray(req)))
            return o
        }
        /** A refusal in plain words. Google answers 400 for a bad key and also for things a new key does not cure. */
        internal fun refusal(code: Int, body: String): String {
            val e = try { JSONObject(body).optJSONObject("error") } catch (_: JSONException) { null }
            val details = e?.optJSONArray("details") ?: JSONArray()
            val badKey = (0 until details.length()).any { details.optJSONObject(it)?.optString("reason") == "API_KEY_INVALID" }
            return when {
                code == 401 || code == 403 || badKey -> "Gemini did not accept the key. Check it in Settings."
                code == 400 && e?.optString("status") == "FAILED_PRECONDITION" -> "Google does not offer Gemini for this key where you are."
                code == 400 -> "Gemini refused the request. Try saying it another way."
                code == 429 -> "The Gemini limit is used up for now. Try again later."
                else -> "Gemini is having trouble. Try again in a moment."
            }
        }
        private fun p(type: String, d: String) = JSONObject().put("type", type).put("description", d)

        val declarations: JSONArray = JSONArray()
            .put(fn("open_app", "Open an installed app by name.", JSONObject().put("name", p("string", "App name")), listOf("name")))
            .put(fn("dial", "Open the dialer with a number. Never places the call.", JSONObject().put("number", p("string", "Phone number")), listOf("number")))
            .put(fn("set_timer", "Start a countdown timer.", JSONObject().put("seconds", p("integer", "Length in seconds")).put("label", p("string", "Label")), listOf("seconds")))
            .put(fn("set_alarm", "Set an alarm at a 24h time.", JSONObject().put("hour", p("integer", "0-23")).put("minute", p("integer", "0-59")), listOf("hour", "minute")))
            .put(fn("torch", "Turn the flashlight on or off.", JSONObject().put("on", p("boolean", "true = on")), listOf("on")))
            .put(fn("set_volume", "Set media volume 0-100.", JSONObject().put("level", p("integer", "0-100")), listOf("level")))
            .put(fn("battery", "Read battery level."))
            .put(fn("open_url", "Open an http or https link.", JSONObject().put("url", p("string", "URL")), listOf("url")))
            .put(fn("web_search", "Search the web in the browser.", JSONObject().put("query", p("string", "Query")), listOf("query")))
            .put(fn("navigate", "Show a place or directions in the maps app.", JSONObject().put("place", p("string", "Place")), listOf("place")))
            .put(fn("open_settings", "Open a system settings page.", JSONObject().put("page", p("string", "wifi|bluetooth|display|sound|location|battery|apps|general")), listOf("page")))
            .put(fn("get_time", "Current local time."))
            .put(fn("get_date", "Current local date."))
    }

    override suspend fun ask(text: String, tools: Boolean): String = withContext(Dispatchers.IO) {
        val key = keyProvider() ?: throw GeminiException("Add a Gemini key in Settings first.")
        val before = history
        val turn = JSONArray(before.toString())
        try {
            turn.put(JSONObject().put("role", "user").put("parts", JSONArray().put(JSONObject().put("text", text))))
            var last = ""
            for (round in 0 until 5) {
                val content = call(key, turn, tools)
                turn.put(content) // verbatim: it carries the thought signatures the next round needs
                val parts = content.optJSONArray("parts") ?: JSONArray()
                val all = (0 until parts.length()).map { parts.getJSONObject(it) }
                val calls = if (tools) all.filter { it.has("functionCall") } else emptyList()
                if (calls.isEmpty()) {
                    val out = all.filterNot { it.optBoolean("thought") }.mapNotNull { it.optString("text").ifBlank { null } }.joinToString(" ").trim()
                    if (out.isEmpty()) throw GeminiException("Gemini had no answer. Try saying it another way.")
                    ensureActive() // stopped while Google was answering: as if it had not been asked
                    // shared text does not stay in the conversation, and a turn that outlived its conversation does not come back
                    if (tools) synchronized(this@Gemini) { if (history === before) history = trimmed(turn) }
                    return@withContext out
                }
                val replies = JSONArray()
                for (c in calls) {
                    val fc = c.getJSONObject("functionCall")
                    ensureActive() // "Stop" must also stop actions that have not happened yet
                    val r = exec(fc.getString("name"), fc.optJSONObject("args") ?: JSONObject())
                    last = r.text
                    val fr = JSONObject().put("name", fc.getString("name")).put("response", JSONObject().put("ok", r.ok).put("result", r.text))
                    if (fc.has("id")) fr.put("id", fc.getString("id"))
                    replies.put(JSONObject().put("functionResponse", fr))
                }
                turn.put(JSONObject().put("role", "user").put("parts", replies))
            }
            last.ifEmpty { "I stopped after several steps." }
        } catch (e: JSONException) {
            throw GeminiException("Gemini sent an answer I could not read. Try again.")
        }
    }

    /** The recent past, starting with something the person said. */
    private fun trimmed(turns: JSONArray): JSONArray {
        while (turns.length() > 16) turns.remove(0)
        while (turns.length() > 0) {
            val h = turns.getJSONObject(0)
            val first = h.optJSONArray("parts")?.optJSONObject(0)
            if (h.optString("role") == "user" && first != null && first.has("text")) break
            turns.remove(0)
        }
        return turns
    }

    private fun call(key: String, contents: JSONArray, tools: Boolean): JSONObject {
        while (true) {
            try {
                return call(key, contents, tools, models.first())
            } catch (e: ModelGone) {
                if (models.size == 1) throw GeminiException("Gemini is not answering this version of the app. Update KRATOS.")
                models = models.drop(1)
            }
        }
    }

    private fun call(key: String, contents: JSONArray, tools: Boolean, model: String): JSONObject {
        val payload = JSONObject()
            .put("systemInstruction", JSONObject().put("parts", JSONArray().put(JSONObject().put("text", SYSTEM))))
            .put("contents", contents)
        if (tools) payload.put("tools", JSONArray().put(JSONObject().put("functionDeclarations", declarations)))
        val body = payload.toString()
        val req = Request.Builder()
            .url("$base$model:generateContent")
            .header("x-goog-api-key", key)
            .post(body.toRequestBody("application/json".toMediaType()))
            .build()
        try {
            http.newCall(req).execute().use { r ->
                val txt = r.body.string()
                if (r.code == 404) throw ModelGone()
                if (!r.isSuccessful) {
                    throw GeminiException(refusal(r.code, txt))
                }
                val cand = JSONObject(txt).optJSONArray("candidates")?.optJSONObject(0)
                    ?: throw GeminiException("Gemini had no answer. Try saying it another way.")
                return cand.optJSONObject("content") ?: throw GeminiException("Gemini would not answer that one.")
            }
        } catch (e: IOException) {
            throw GeminiException("I could not reach Gemini. Check the internet connection.")
        }
    }
}
