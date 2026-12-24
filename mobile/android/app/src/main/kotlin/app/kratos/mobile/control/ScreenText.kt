package app.kratos.mobile.control

import kotlin.math.abs
import org.json.JSONArray
import org.json.JSONObject

// What the PC gets to know about this phone's screen: a short list of the things a person would see and
// press. Pure code over a plain tree, so it is tested without a phone.

/** What a PC may ask of the screen. Android's own accessibility switch allows them, not a switch per op. */
val CONTROL_OPS = listOf("screen", "tap", "long_press", "type", "scroll", "back", "home", "recents")

/** Ops that bring something to the front: with control on, their answer shows it. */
val OPENING_OPS = setOf("open_app", "open_url", "dial")

const val PASSWORD_FIELD = "password field"
private const val MAX_ITEMS = 140
private const val MAX_TEXT = 300
private const val MAX_VALUE = 500
/** A pressable thing taller than this is a page or a card that holds others: its parts are listed, not the whole. */
private const val TALL = 450
private const val MANY_PARTS = 8
/** How far a thing may have moved and still count as the same one, in thousandths of the screen. */
private const val NEAR = 40

/** A rectangle in thousandths of the screen, so the PC never needs to know its size. */
data class Box(val l: Int, val t: Int, val r: Int, val b: Int) {
    val x: Int get() = (l + r) / 2
    val y: Int get() = (t + b) / 2
    val height: Int get() = b - t
    val area: Int get() = (r - l) * (b - t)
    fun holds(px: Int, py: Int) = px in l..r && py in t..b
    fun near(o: Box) = abs(x - o.x) <= NEAR && abs(y - o.y) <= NEAR
    fun json(): JSONArray = JSONArray(listOf(l, t, r, b))
}

/** One part of an app's window, as Android describes it. */
class Node(
    val cls: String = "",
    val text: String = "",
    val desc: String = "",
    val hint: String = "",
    /** The name the app's own code gives it, without the package. */
    val key: String = "",
    val box: Box = Box(0, 0, 1000, 1000),
    val clickable: Boolean = false,
    val longClickable: Boolean = false,
    val editable: Boolean = false,
    val password: Boolean = false,
    val checkable: Boolean = false,
    val checked: Boolean = false,
    val selected: Boolean = false,
    val focused: Boolean = false,
    val enabled: Boolean = true,
    val scrollable: Boolean = false,
    val heading: Boolean = false,
    val children: List<Node> = emptyList(),
    /** Android's own handle, to act on it. */
    val ref: Any? = null,
) {
    val acts: Boolean get() = clickable || longClickable || editable || password || checkable
}

/** One line of the list. */
class Item(val role: String, val text: String, val value: String?, val state: List<String>, val key: String, val box: Box, val node: Node) {
    fun json(): JSONObject = JSONObject().put("role", role).put("text", text).put("at", box.json()).apply {
        if (value != null) put("value", value)
        if (state.isNotEmpty()) put("state", JSONArray(state))
        if (key.isNotEmpty()) put("key", key)
    }
    internal val mark: String get() = "$role|$text|$value|$state|${box.x / 20}|${box.y / 20}"
}

/** Why the content of a screen stays on the phone. */
enum class Hidden(val code: String, val text: String) {
    Private("private", "This is a banking, payment or password app. KRATOS does not read or tap those."),
    Own("own", "KRATOS itself is open on the phone. Only you can use its own screens."),
}

class ScreenText(val app: String, val pkg: String, val title: String, val items: List<Item>, val more: Int = 0, val hidden: Hidden? = null, val scrolls: List<Node> = emptyList()) {
    /** Two screens with the same print show the same. */
    val print: String by lazy { "$pkg|$title|$hidden|" + items.joinToString("\n") { it.mark } }

    /** Tells one question from the next: "OK" is only pressed in the dialog the PC saw. */
    val mark: String get() = "$title|${items.joinToString("|") { "${it.role} ${it.text}" }}".hashCode().toUInt().toString(16)

    fun json(): JSONObject = JSONObject().put("app", app).put("package", pkg).put("mark", mark).put("items", JSONArray(items.map { it.json() })).apply {
        if (title.isNotBlank() && title != app) put("title", title)
        if (more > 0) put("more", more)
        if (hidden != null) put("hidden", hidden.code)
    }

    /**
     * The thing the PC means, as it is on the screen now. Null when it is gone or when two could be meant:
     * a tap must never land on something the PC did not see.
     */
    fun find(pin: Pin): Item? {
        val same = items.filter { it.role == pin.role && it.key == pin.key && it.text == pin.text }
        val near = same.filter { it.box.near(pin.box) }
        return when {
            near.size == 1 -> near[0]
            same.size == 1 && pin.text.isNotBlank() -> same[0]
            else -> null
        }
    }

    /** The PC means this very screen: the same app, and where it named one, the same dialog. */
    fun fits(app: String, mark: String) = (app.isEmpty() || app == pkg) && (mark.isEmpty() || mark == this.mark)

    /** The smallest thing at a point; something that can be pressed goes before plain text. */
    fun at(x: Int, y: Int): Item? = items.filter { it.box.holds(x, y) }.sortedBy { it.box.area }.let { all -> all.firstOrNull { it.node.acts } ?: all.firstOrNull() }

    val focusedField: Item? get() = items.firstOrNull { it.role == "field" && "focused" in it.state }

    companion object {
        fun hidden(app: String, pkg: String, why: Hidden) = ScreenText(app, pkg, "", emptyList(), hidden = why)

        /** [roots]: the windows of the app in front, the topmost first. */
        fun of(app: String, pkg: String, title: String, roots: List<Node>): ScreenText {
            val reader = Reader()
            roots.forEach { reader.visit(it) }
            return ScreenText(app, pkg, title, reader.items, reader.more, scrolls = reader.scrolls)
        }
    }
}

/** What the PC saw when it chose a line: enough to find it again, or to notice that it is gone. */
class Pin(val role: String, val text: String, val key: String, val box: Box) {
    companion object {
        fun from(j: JSONObject?): Pin? {
            val at = j?.optJSONArray("at")?.takeIf { it.length() == 4 } ?: return null
            return Pin(j.optString("role"), j.optString("text"), j.optString("key"), Box(at.optInt(0), at.optInt(1), at.optInt(2), at.optInt(3)))
        }
    }
}

private val secretWords = Regex("pass(word|wort|code|phrase|key)|(^|[^a-z])(pin(?![ -]?code)|cvv|cvc)([^a-z]|$)|पासवर्ड|contraseña|mot de passe")

/** A field that asks for a secret, also when the app shows its letters: some only say so in its name. */
fun asksForSecret(hint: String, desc: String, key: String): Boolean = secretWords.containsMatchIn("$hint $desc ${key.replace('_', ' ')}".lowercase())

private fun tidy(s: String, most: Int = MAX_TEXT): String {
    val one = s.replace(Regex("\\s+"), " ").trim()
    return if (one.length <= most) one else one.take(most - 1).trimEnd() + "…"
}

private class Reader {
    val items = mutableListOf<Item>()
    val scrolls = mutableListOf<Node>()
    var more = 0

    fun visit(n: Node) {
        if (n.scrollable) scrolls += n
        when {
            n.password || n.editable && asksForSecret(n.hint, n.desc, n.key) -> add(n, "field", PASSWORD_FIELD, null)
            n.editable -> {
                val label = n.hint.ifBlank { n.desc }.ifBlank { name(n) }
                add(n, "field", tidy(label), n.text.takeIf { it != n.hint && it.isNotBlank() }?.let { tidy(it, MAX_VALUE) })
            }
            n.acts -> pressable(n)
            else -> {
                val said = n.text.ifBlank { n.desc }
                if (said.isNotBlank()) add(n, if (n.heading) "heading" else "text", tidy(said), null)
                n.children.forEach { visit(it) }
            }
        }
    }

    private fun pressable(n: Node) {
        val parts = mutableListOf<String>()
        gather(n, parts)
        if (n.children.isNotEmpty() && (n.box.height > TALL || parts.size > MANY_PARTS)) {
            n.children.forEach { visit(it) }
            return
        }
        add(n, role(n, parts.size), tidy(parts.distinct().joinToString(", ")).ifEmpty { name(n) }, null)
        n.children.forEach { inside(it) }
    }

    /** What a pressable thing says: its own words and those of its parts that cannot be pressed themselves. */
    private fun gather(n: Node, into: MutableList<String>) {
        n.text.ifBlank { n.desc }.takeIf { it.isNotBlank() }?.let { into += it }
        n.children.forEach { if (!it.acts) gather(it, into) }
    }

    private fun inside(n: Node) {
        if (n.acts) return visit(n)
        if (n.scrollable) scrolls += n
        n.children.forEach { inside(it) }
    }

    private fun name(n: Node) = n.key.replace('_', ' ').trim()

    private fun role(n: Node, parts: Int): String {
        val c = n.cls.substringAfterLast('.')
        return when {
            "Switch" in c || "Toggle" in c -> "switch"
            "CheckBox" in c || "CheckedText" in c -> "checkbox"
            "RadioButton" in c -> "radio"
            "SeekBar" in c || "Slider" in c -> "slider"
            "Button" in c || "Image" in c -> "button"
            n.checkable -> "checkbox"
            parts > 1 -> "item"
            else -> "button"
        }
    }

    private fun add(n: Node, role: String, text: String, value: String?) {
        if (items.size >= MAX_ITEMS) { more++; return }
        // the same words twice in one place are one thing to a person
        if (role == "text" && items.lastOrNull()?.let { it.text == text && it.box.near(n.box) } == true) return
        val state = buildList {
            if (n.checkable) add(if (n.checked) "on" else "off")
            if (n.selected) add("selected")
            if (n.focused && role == "field") add("focused")
            if (!n.enabled) add("greyed out")
        }
        items += Item(role, text, value, state, n.key, n.box, n)
    }
}

/** Why nothing is done right now. */
enum class Refusal(val code: String, val text: String) {
    Off("control_off", "KRATOS control is off on the phone. Tap the message from KRATOS there, or open Settings, Accessibility, KRATOS control, and turn it on."),
    Asleep("locked", "The phone's screen is off. Wake and unlock it first; I never unlock it."),
    Locked("locked", "The phone is locked. Unlock it first; I never unlock it."),
    Stopped("stopped", "You pressed Stop on the phone, so I stopped using it."),
}

/** The one place that decides whether a request may touch the screen at all. The lock goes before everything. */
fun refusal(locked: Boolean, awake: Boolean, on: Boolean, stopped: Boolean): Refusal? = when {
    !awake -> Refusal.Asleep
    locked -> Refusal.Locked
    !on -> Refusal.Off
    stopped -> Refusal.Stopped
    else -> null
}

private const val QUIET_MS = 300L
private const val FIRST_MS = 600L
const val SETTLE_MS = 2_500L

/** The screen has come to rest: nothing moved for a moment, or it never will. [last]: when something last moved. */
fun settled(start: Long, last: Long, now: Long): Boolean = when {
    now - start >= SETTLE_MS -> true
    last < start -> now - start >= FIRST_MS
    else -> now - last >= QUIET_MS
}
