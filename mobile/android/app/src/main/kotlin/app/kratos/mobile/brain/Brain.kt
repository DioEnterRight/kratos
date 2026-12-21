package app.kratos.mobile.brain

import app.kratos.mobile.link.LinkManager
import app.kratos.mobile.store.Store
import org.json.JSONObject

class Brain(
    private val store: Store,
    private val device: Device,
    private val gemini: Gemini,
    private val link: LinkManager,
) {
    /** Runs one Gemini function call on the phone. */
    fun execTool(name: String, a: JSONObject): Outcome = when (name) {
        "open_app" -> device.openApp(a.optString("name"))
        "dial" -> device.dial(a.optString("number"))
        "set_timer" -> device.timer(a.optInt("seconds"), a.optString("label"))
        "set_alarm" -> device.alarm(a.optInt("hour", -1), a.optInt("minute", -1), "")
        "torch" -> device.torch(a.optBoolean("on", true))
        "set_volume" -> device.volume(a.optInt("level", 50).coerceIn(0, 100), 0)
        "battery" -> device.battery()
        "open_url" -> device.openUrl(a.optString("url"))
        "web_search" -> device.search(a.optString("query"))
        "open_settings" -> device.openSettings(a.optString("page"))
        "get_time" -> device.timeText()
        "get_date" -> device.dateText()
        else -> Outcome(false, "Unknown function.")
    }

    /** "This phone": local intents first, then Gemini (key), then the PC (linked), else an honest limit. */
    suspend fun askPhone(text: String): String {
        Intents.parse(text)?.let { return device.run(it).text }
        if (store.geminiKey() != null) {
            return try { gemini.ask(text) } catch (e: GeminiException) { e.message ?: "Gemini failed." }
        }
        if (link.isOnline()) return askPc(text)
        return if (store.paired.value != null) "The PC is offline and I have no Gemini key. I only know phone commands offline: apps, call, timer, alarm, torch, volume, battery, settings, time."
        else "I only know phone commands without a key: apps, call, timer, alarm, torch, volume, battery, settings, time. Add a Gemini key or pair with the PC for the rest."
    }

    suspend fun askPc(text: String): String =
        try { link.ask(text) } catch (e: app.kratos.mobile.link.LinkException) { e.message ?: "PC unreachable." }
}
