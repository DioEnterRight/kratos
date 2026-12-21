package app.kratos.mobile.brain

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject

class GeminiException(message: String) : Exception(message)

/** Minimal Gemini REST chat with function calling. The key is sent in a header, never in the URL, never logged. */
class Gemini(
    private val keyProvider: () -> String?,
    private val exec: (String, JSONObject) -> Outcome,
    private val http: OkHttpClient = OkHttpClient.Builder().callTimeout(40, TimeUnit.SECONDS).build(),
    private val model: String = "gemini-flash-latest",
) {
    private val history = JSONArray()

    companion object {
        const val SYSTEM = "You are KRATOS, a terse phone assistant. Answer in one or two short sentences, in the user's language " +
            "(English or Hinglish). Use the functions to act on the phone and never claim an action worked unless the function result says so. " +
            "You cannot place calls, read contacts, or send messages."

        private fun fn(name: String, desc: String, props: JSONObject = JSONObject(), req: List<String> = emptyList()): JSONObject {
            val o = JSONObject().put("name", name).put("description", desc)
            if (props.length() > 0) o.put("parameters", JSONObject().put("type", "object").put("properties", props).put("required", JSONArray(req)))
            return o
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
            .put(fn("open_settings", "Open a system settings page.", JSONObject().put("page", p("string", "wifi|bluetooth|display|sound|location|battery|apps|general")), listOf("page")))
            .put(fn("get_time", "Current local time."))
            .put(fn("get_date", "Current local date."))
    }

    fun reset() { while (history.length() > 0) history.remove(0) }

    suspend fun ask(text: String): String = withContext(Dispatchers.IO) {
        val key = keyProvider() ?: throw GeminiException("No Gemini key set.")
        val mark = history.length()
        try {
            history.put(JSONObject().put("role", "user").put("parts", JSONArray().put(JSONObject().put("text", text))))
            for (round in 0 until 5) {
                val content = call(key)
                history.put(content)
                val parts = content.optJSONArray("parts") ?: JSONArray()
                val calls = (0 until parts.length()).map { parts.getJSONObject(it) }.filter { it.has("functionCall") }
                if (calls.isEmpty()) {
                    val out = (0 until parts.length()).mapNotNull { parts.getJSONObject(it).optString("text").ifBlank { null } }.joinToString(" ").trim()
                    trim()
                    return@withContext out.ifEmpty { "Done." }
                }
                val replies = JSONArray()
                for (c in calls) {
                    val fc = c.getJSONObject("functionCall")
                    val r = exec(fc.getString("name"), fc.optJSONObject("args") ?: JSONObject())
                    replies.put(JSONObject().put("functionResponse", JSONObject().put("name", fc.getString("name"))
                        .put("response", JSONObject().put("ok", r.ok).put("result", r.text))))
                }
                history.put(JSONObject().put("role", "user").put("parts", replies))
            }
            trim()
            "Done."
        } catch (e: Exception) {
            while (history.length() > mark) history.remove(history.length() - 1)
            throw e
        }
    }

    private fun trim() {
        while (history.length() > 16) history.remove(0)
        // history must start with a plain user text turn
        while (history.length() > 0) {
            val h = history.getJSONObject(0)
            val first = h.optJSONArray("parts")?.optJSONObject(0)
            if (h.optString("role") == "user" && first != null && first.has("text")) break
            history.remove(0)
        }
    }

    private fun call(key: String): JSONObject {
        val body = JSONObject()
            .put("systemInstruction", JSONObject().put("parts", JSONArray().put(JSONObject().put("text", SYSTEM))))
            .put("contents", history)
            .put("tools", JSONArray().put(JSONObject().put("functionDeclarations", declarations)))
            .toString()
        val req = Request.Builder()
            .url("https://generativelanguage.googleapis.com/v1beta/models/$model:generateContent")
            .header("x-goog-api-key", key)
            .post(body.toRequestBody("application/json".toMediaType()))
            .build()
        try {
            http.newCall(req).execute().use { r ->
                val txt = r.body?.string().orEmpty()
                if (!r.isSuccessful) {
                    throw GeminiException(when (r.code) {
                        400, 401, 403 -> "Gemini rejected the key or request (${r.code})."
                        429 -> "Gemini quota reached. Try later."
                        else -> "Gemini error ${r.code}."
                    })
                }
                val cand = JSONObject(txt).optJSONArray("candidates")?.optJSONObject(0)
                    ?: throw GeminiException("Gemini gave no answer.")
                return cand.optJSONObject("content") ?: throw GeminiException("Gemini answer was blocked or empty.")
            }
        } catch (e: IOException) {
            throw GeminiException("No network to reach Gemini.")
        }
    }
}
