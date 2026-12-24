package app.kratos.mobile.link

import app.kratos.mobile.brain.clipTo
import java.net.URLDecoder
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

const val DEFAULT_PORT = 47815
const val MAX_FRAME = 4 * 1024 * 1024
/** What the PC accepts in one `ask`, and what the phone puts on its clipboard. */
const val MAX_ASK = 4000
const val MAX_CLIP = 20_000
/** What the phone shows of the PC's words. A frame may hold far more than a screen can draw. */
const val MAX_REPLY = 8_000
const val MAX_EVENT = 2_000
const val MAX_ERROR = 300
private const val MAX_LINE = 200
private const val MAX_DEPTH = 32

/**
 * Strict JSON that is not nested deeper than any message of the protocol. Android's reader calls itself
 * for every level, so a deep one would end the app; it also takes single quotes, comments and bare
 * words, which could hide the nesting from this check, so those are refused as well.
 */
internal fun plainJson(text: String): Boolean {
    var depth = 0
    var word = false
    var i = 0
    while (i < text.length) {
        val c = text[i]
        val part = c in 'a'..'z' || c in 'A'..'Z' || c in '0'..'9' || c == '-' || c == '+' || c == '.'
        when {
            c == '"' -> {
                if (word) return false
                i++
                while (i < text.length && text[i] != '"') i += if (text[i] == '\\') 2 else 1
                if (i >= text.length) return false
            }
            c == '{' || c == '[' -> if (++depth > MAX_DEPTH) return false
            c == '}' || c == ']' -> depth--
            !(part || c == ':' || c == ',' || c == ' ' || c == '\n' || c == '\r' || c == '\t') -> return false
        }
        word = part
        i++
    }
    return true
}

/** Every message from the PC goes through here. */
internal fun readJson(text: String): JSONObject {
    if (!plainJson(text)) throw JSONException("not a KRATOS message")
    return JSONObject(text)
}

/** Every `do` op the phone can execute. Anything else is answered ok:false. */
val ALL_DO_OPS = listOf(
    "notify", "say", "ring", "open_url", "open_app", "torch",
    "clip_set", "clip_get", "battery", "volume", "timer", "alarm", "dial",
)

/** What a PC may do before the person switches anything: the clipboard and links start off. */
val DEFAULT_DO_OPS = ALL_DO_OPS.toSet() - setOf("clip_set", "clip_get", "open_url")

/** What a different PC may do: nothing that was switched on for the one before, and nothing the person switched off. */
fun opsForNewPc(ops: Set<String>): Set<String> = ops intersect DEFAULT_DO_OPS

const val NOT_A_CODE = "That is not a KRATOS pairing code. Make a new one on the PC and try again."
private const val MAX_HOSTS = 8
private const val MAX_ID = 64

/** A name from outside, without control or direction-changing characters. */
fun cleanName(raw: String, fallback: String = "PC"): String =
    raw.filter { !it.isISOControl() && Character.getType(it) != Character.FORMAT.toInt() }.trim().take(64).ifEmpty { fallback }

/**
 * A pairing code may only point into the local network: private, link-local or carrier-grade NAT
 * (Tailscale) addresses, unique-local IPv6, or an mDNS name. Loopback is for tests.
 */
object Hosts {
    private val v4 = Regex("(0|[1-9]\\d{0,2})\\.(0|[1-9]\\d{0,2})\\.(0|[1-9]\\d{0,2})\\.(0|[1-9]\\d{0,2})")
    private val mdns = Regex("([A-Za-z0-9]([A-Za-z0-9_\\-]{0,61}[A-Za-z0-9])?\\.)+[Ll][Oo][Cc][Aa][Ll]")
    private val v6chars = Regex("[0-9A-Fa-f:]{2,39}")

    fun allowed(host: String, loopback: Boolean = false): Boolean {
        if (host.length > 253) return false
        v4.matchEntire(host)?.let { m ->
            val o = m.groupValues.drop(1).map { it.toInt() }
            if (o.any { it > 255 }) return false
            return o[0] == 10 || (o[0] == 172 && o[1] in 16..31) || (o[0] == 192 && o[1] == 168) ||
                (o[0] == 169 && o[1] == 254) || (o[0] == 100 && o[1] in 64..127) || (loopback && o[0] == 127)
        }
        if (mdns.matches(host)) return true
        val bare = if (host.startsWith("[") && host.endsWith("]")) host.substring(1, host.length - 1) else host
        if (!v6chars.matches(bare) || bare.count { it == ':' } < 2) return false
        // a literal with colons is parsed, never looked up
        val b = try { java.net.InetAddress.getByName(bare).address } catch (e: Exception) { return false }
        if (b.size != 16) return false
        if (loopback && b.take(15).all { it.toInt() == 0 } && b[15].toInt() == 1) return true
        val first = b[0].toInt() and 0xff
        return (first and 0xfe) == 0xfc || (first == 0xfe && (b[1].toInt() and 0xc0) == 0x80)
    }
}

data class PairingLink(val id: String, val key: ByteArray, val port: Int, val hosts: List<String>, val name: String)

/**
 * Whether this code can only lead to the PC the phone already knows: same port, and no address it has
 * not used before. One known address is not enough, or a stranger's code could add it and look familiar.
 */
fun PairingLink.samePc(knownHosts: List<String>, knownPort: Int): Boolean = samePc(hosts, port, knownHosts, knownPort)

fun samePc(hosts: List<String>, port: Int, knownHosts: List<String>, knownPort: Int): Boolean =
    port == knownPort && hosts.all { h -> knownHosts.any { it.equals(h, ignoreCase = true) } }

object PairingLinks {
    /** Returns null when the text is not a valid v1 pairing link. */
    fun parse(text: String, loopback: Boolean = false): PairingLink? {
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
        val id = q["i"]?.takeIf { it.isNotBlank() && it.length <= MAX_ID } ?: return null
        val key = try { B64.dec(q["k"] ?: return null) } catch (e: IllegalArgumentException) { return null }
        if (key.size != 32) return null
        val port = (q["p"] ?: DEFAULT_PORT.toString()).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val hosts = (q["h"] ?: "").split(',').map { it.trim() }.filter { it.isNotEmpty() }
        if (hosts.isEmpty() || hosts.size > MAX_HOSTS || hosts.any { !Hosts.allowed(it, loopback) }) return null
        val name = cleanName(q["n"] ?: "PC")
        return PairingLink(id, key, port, hosts, name)
    }
}

/** An answer to show in the transcript; `ok` false means it did not do what was asked, `note` is a quiet line under it. */
data class Reply(val text: String, val ok: Boolean = true, val note: String? = null) {
    companion object {
        fun from(m: JSONObject): Reply {
            val all = m.optString("text").ifBlank { "Done." }
            return Reply(all.clipTo(MAX_REPLY), m.optBoolean("ok", true), if (all.length > MAX_REPLY) "The answer was longer. This is the first part." else null)
        }
    }
}

data class PcEvent(val kind: String, val title: String, val text: String) {
    companion object {
        fun from(m: JSONObject) = PcEvent(m.optString("kind", "info").clipTo(MAX_LINE), m.optString("title", "KRATOS").clipTo(MAX_LINE), m.optString("text").clipTo(MAX_EVENT))
    }
}

/** What went wrong at the PC, in its own words. */
fun errorFrom(m: JSONObject) = LinkException(m.optString("code", "error"), m.optString("text").clipTo(MAX_ERROR).ifBlank { "The PC could not do that." })

/**
 * A handshake error is not authenticated, so anything on the network could have written it: only
 * the code is read, and these are the words for it.
 */
fun linkErrorText(code: String): String =
    when (code) {
        "version" -> "This app and the PC are different versions. Update both."
        "unknown" -> "The PC does not know this phone. Pair again."
        "expired" -> "That pairing code was used or has expired. Make a new one on the PC."
        "auth" -> "The PC could not verify this phone. Pair again."
        "busy" -> "The PC is busy. Trying again shortly."
        else -> "The link to the PC failed. Try again."
    }

/**
 * Several addresses were tried: which failure to tell. A PC that answered says more than an address
 * that did not, and the first such answer stands.
 */
internal fun moreTelling(last: LinkException, now: LinkException): LinkException {
    fun weight(e: LinkException) = when (e.code) { "net" -> 0; "closed" -> 1; else -> 2 }
    return if (weight(last) == 0 || weight(now) > weight(last)) now else last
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
            throw LinkException(code, linkErrorText(code))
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
        if (pcNonce.size != 16 || pcMac.size != 32) throw LinkException("auth", linkErrorText("auth"))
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
    /** Optional abilities this PC listed; empty for one that does not know about them. */
    val can: Set<String> = emptySet(),
) {
    /** Something is running there that Stop would end. */
    val busy: Boolean get() = !halted && mode in setOf("thinking", "executing", "speaking")

    companion object {
        fun from(j: JSONObject) = PcState(
            name = j.optString("name").clipTo(MAX_LINE),
            mode = j.optString("mode", "idle").clipTo(MAX_LINE),
            brain = j.optString("brain").clipTo(MAX_LINE),
            cpu = j.optInt("cpu"),
            ram = j.optInt("ram"),
            battery = if (j.isNull("battery") || !j.has("battery")) null else j.optInt("battery"),
            halted = j.optBoolean("halted"),
            pending = if (j.isNull("pending") || !j.has("pending")) null else j.optString("pending").clipTo(MAX_EVENT).ifBlank { null },
            screen = j.optBoolean("screen"),
            can = j.optJSONArray("can")?.let { a -> (0 until minOf(a.length(), 32)).mapNotNull { (a.opt(it) as? String)?.clipTo(MAX_LINE) }.toSet() } ?: emptySet(),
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

    /** `text` is the person's own words; anything from another app goes into `quote`. */
    fun ask(id: Int, text: String, quote: String? = null): String =
        JSONObject().put("t", "ask").put("id", id).put("text", text).apply { if (quote != null) put("quote", quote) }.toString()
    fun cancel(): String = JSONObject().put("t", "cancel").toString()
    fun hardStop(): String = JSONObject().put("t", "hard_stop").toString()
    fun screen(id: Int): String = JSONObject().put("t", "screen").put("id", id).toString()
    fun clipSet(id: Int, text: String): String = JSONObject().put("t", "clip_set").put("id", id).put("text", text).toString()
    fun clipGet(id: Int): String = JSONObject().put("t", "clip_get").put("id", id).toString()
    fun ping(): String = JSONObject().put("t", "ping").toString()
    fun pong(): String = JSONObject().put("t", "pong").toString()

    fun did(id: Int, ok: Boolean, text: String, data: JSONObject? = null): String {
        val o = JSONObject().put("t", "did").put("id", id).put("ok", ok).put("text", text)
        if (data != null) o.put("data", data)
        return o.toString()
    }
}
