package app.kratos.mobile.link

import java.net.URLDecoder
import org.json.JSONArray
import org.json.JSONObject

const val DEFAULT_PORT = 47815
const val MAX_FRAME = 4 * 1024 * 1024
/** What the PC accepts in one `ask`, and what the phone puts on its clipboard. */
const val MAX_ASK = 4000
const val MAX_CLIP = 20_000

/** Every `do` op the phone can execute. Anything else is answered ok:false. */
val ALL_DO_OPS = listOf(
    "notify", "say", "ring", "open_url", "open_app", "torch",
    "clip_set", "clip_get", "battery", "volume", "timer", "alarm", "dial",
)

data class PairingLink(val id: String, val key: ByteArray, val port: Int, val hosts: List<String>, val name: String)

object PairingLinks {
    private val hostOk = Regex("^[A-Za-z0-9._\\-]{1,253}$|^\\[[0-9A-Fa-f:.]{2,45}]$")

    /** Returns null when the text is not a valid v1 pairing link. */
    fun parse(text: String): PairingLink? {
        val t = text.trim()
        val prefix = "kratos://pair?"
        if (!t.startsWith(prefix, ignoreCase = true)) return null
        val q = mutableMapOf<String, String>()
        for (part in t.substring(prefix.length).split('&')) {
            if (part.isEmpty()) continue
            val i = part.indexOf('=')
            val k = if (i < 0) part else part.substring(0, i)
            val v = if (i < 0) "" else part.substring(i + 1)
            try {
                q[k] = URLDecoder.decode(v.replace("+", "%2B"), "UTF-8")
            } catch (e: IllegalArgumentException) {
                return null
            }
        }
        if (q["v"] != "1") return null
        val id = q["i"]?.takeIf { it.isNotBlank() && it.length <= 128 } ?: return null
        val key = try { B64.dec(q["k"] ?: return null) } catch (e: IllegalArgumentException) { return null }
        if (key.size != 32) return null
        val port = (q["p"] ?: DEFAULT_PORT.toString()).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val hosts = (q["h"] ?: "").split(',').map { it.trim() }.filter { it.isNotEmpty() }
        if (hosts.isEmpty() || hosts.size > 16 || hosts.any { !hostOk.matches(it) }) return null
        val name = (q["n"] ?: "PC").trim().take(64).ifEmpty { "PC" }
        return PairingLink(id, key, port, hosts, name)
    }
}

/** An answer to show in the transcript; `ok` false means it did not do what was asked. */
data class Reply(val text: String, val ok: Boolean = true)

/** The PC's handshake errors carry only a code; this is what a person reads. */
fun linkErrorText(code: String, text: String = ""): String = text.ifBlank {
    when (code) {
        "version" -> "This app and the PC are different versions. Update both."
        "unknown" -> "The PC does not know this phone. Pair again."
        "expired" -> "That pairing code was used or has expired. Make a new one on the PC."
        "auth" -> "The PC could not verify this phone. Pair again."
        "busy" -> "The PC is busy. Trying again shortly."
        else -> "The link to the PC failed. Try again."
    }
}

class Channel(val send: FrameCipher, val recv: FrameCipher, val phoneMac: ByteArray)

/** Phone side of the handshake. Ephemeral key and nonce are injectable so tests can pin them. */
class PhoneHandshake(
    val mode: String,
    val id: String,
    private val psk: ByteArray,
    private val eph: Ephemeral = Crypto.newEphemeral(),
    private val nonce: ByteArray = Crypto.random(16),
) {
    fun helloJson(): String = JSONObject()
        .put("t", "hello").put("v", 1).put("mode", mode).put("id", id)
        .put("epk", B64.enc(eph.epk)).put("n", B64.enc(nonce)).toString()

    /** Verifies the PC's hello (mac) and returns the sealed channel. Throws [LinkException]. */
    fun complete(pc: JSONObject): Channel {
        if (pc.optString("t") == "error") {
            val code = pc.optString("code", "error")
            throw LinkException(code, linkErrorText(code, pc.optString("text")))
        }
        if (pc.optString("t") != "hello") throw LinkException("version", linkErrorText("version"))
        val pcEpk: ByteArray
        val pcNonce: ByteArray
        val pcMac: ByteArray
        try {
            pcEpk = B64.dec(pc.getString("epk"))
            pcNonce = B64.dec(pc.getString("n"))
            pcMac = B64.dec(pc.getString("mac"))
        } catch (e: Exception) {
            throw LinkException("auth", linkErrorText("auth"))
        }
        val shared = Crypto.ecdh(eph.priv, pcEpk)
        val th = Crypto.transcriptHash(mode, id, eph.epk, nonce, pcEpk, pcNonce)
        val keys = Crypto.deriveKeys(psk, shared, th)
        if (!Crypto.constantTimeEquals(keys.pcMac, pcMac)) throw LinkException("auth", linkErrorText("auth"))
        return Channel(FrameCipher(keys.phoneToPc), FrameCipher(keys.pcToPhone), keys.phoneMac)
    }

    fun authJson(ch: Channel): String = JSONObject().put("t", "auth").put("mac", B64.enc(ch.phoneMac)).toString()
}

data class PcState(
    val name: String = "",
    val mode: String = "idle",
    val brain: String = "",
    val cpu: Int = 0,
    val ram: Int = 0,
    val battery: Int? = null,
    val halted: Boolean = false,
    val pending: String? = null,
    val screen: Boolean = false,
) {
    companion object {
        fun from(j: JSONObject) = PcState(
            name = j.optString("name"),
            mode = j.optString("mode", "idle"),
            brain = j.optString("brain"),
            cpu = j.optInt("cpu"),
            ram = j.optInt("ram"),
            battery = if (j.isNull("battery") || !j.has("battery")) null else j.optInt("battery"),
            halted = j.optBoolean("halted"),
            pending = if (j.isNull("pending") || !j.has("pending")) null else j.optString("pending").ifBlank { null },
            screen = j.optBoolean("screen"),
        )
    }
}

/** Builders for phone -> PC plain messages. */
object Msg {
    fun hi(name: String, platform: String, app: String, can: List<String>): String =
        JSONObject().put("t", "hi").put("name", name).put("platform", platform).put("app", app)
            .put("can", JSONArray(can)).toString()

    fun pair(name: String, platform: String, app: String): String =
        JSONObject().put("t", "pair").put("name", name).put("platform", platform).put("app", app).toString()

    fun ask(id: Int, text: String): String = JSONObject().put("t", "ask").put("id", id).put("text", text).toString()
    fun cancel(): String = JSONObject().put("t", "cancel").toString()
    fun hardStop(): String = JSONObject().put("t", "hard_stop").toString()
    fun screen(id: Int): String = JSONObject().put("t", "screen").put("id", id).toString()
    fun clipSet(id: Int, text: String): String = JSONObject().put("t", "clip_set").put("id", id).put("text", text).toString()
    fun clipGet(id: Int): String = JSONObject().put("t", "clip_get").put("id", id).toString()
    fun ping(): String = JSONObject().put("t", "ping").toString()

    fun did(id: Int, ok: Boolean, text: String, data: JSONObject? = null): String {
        val o = JSONObject().put("t", "did").put("id", id).put("ok", ok).put("text", text)
        if (data != null) o.put("data", data)
        return o.toString()
    }
}
