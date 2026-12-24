package app.kratos.mobile.control

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.content.Intent
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.text.InputType
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction
import android.view.accessibility.AccessibilityWindowInfo
import kotlin.coroutines.resume
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull

/**
 * "KRATOS control": the hands and eyes on this phone, switched on by the person in Android's accessibility
 * settings. It does nothing by itself; [Control] decides and calls it, one step at a time.
 */
class ControlService : AccessibilityService() {
    @Volatile private var moved = 0L

    override fun onServiceConnected() { live = this; watch(false); state.value = true }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        // the clock and the signal bars never stop
        if (event.packageName == SYSTEM_UI && event.eventType == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) return
        moved = SystemClock.elapsedRealtime()
    }

    override fun onInterrupt() {}

    override fun onUnbind(intent: Intent?): Boolean { gone(); return super.onUnbind(intent) }

    override fun onDestroy() { gone(); super.onDestroy() }

    private fun gone() { if (live === this) { live = null; state.value = false } }

    /** Hears what moves on the screen only while it works, so the phone's battery does not pay for the rest of the day. */
    fun watch(on: Boolean) {
        val info = serviceInfo ?: return
        info.eventTypes = if (on) WORKING else AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED
        serviceInfo = info
    }

    /** Waits until the screen has come to rest after something that began at [start]. */
    suspend fun rest(start: Long) {
        while (!settled(start, moved, SystemClock.elapsedRealtime())) delay(30)
    }

    // ---- eyes --------------------------------------------------------------

    /** The screen now. Between two apps there is no window for a moment: that is waited out. */
    suspend fun look(): ScreenText {
        repeat(12) {
            read()?.let { return it }
            delay(80)
        }
        return ScreenText("", "", "", emptyList())
    }

    /** The package of the app in front. */
    fun front(): String = root()?.packageName?.toString().orEmpty()

    private fun root(): AccessibilityNodeInfo? =
        if (Build.VERSION.SDK_INT >= 33) getRootInActiveWindow(AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_HYBRID) else rootInActiveWindow

    private fun read(): ScreenText? {
        if (Build.VERSION.SDK_INT >= 33) clearCache()
        val root = root() ?: return null
        val pkg = root.packageName?.toString().orEmpty()
        val own = root.window
        val all = windows
        // menus and pop-ups of the same app lie above its page in windows of their own
        val above = if (own == null) emptyList() else all.filter { it.type == AccessibilityWindowInfo.TYPE_APPLICATION && it.id != own.id && it.layer > own.layer }
            .sortedByDescending { it.layer }.mapNotNull { it.root }.filter { it.packageName == root.packageName }
        val title = own?.title?.toString().orEmpty()
        val app = label(pkg)
        if (pkg == packageName) return ScreenText.hidden(app, pkg, Hidden.Own)
        if (PrivateApps.hides(pkg, "$app $title")) return ScreenText.hidden(app, pkg, Hidden.Private)
        val screen = size()
        var left = MAX_NODES
        fun node(n: AccessibilityNodeInfo, depth: Int): Node? {
            if (depth > MAX_DEPTH || left <= 0 || !n.isVisibleToUser) return null
            left--
            val r = Rect().also { n.getBoundsInScreen(it) }
            if (!r.intersect(screen)) return null
            val box = Box(r.left * 1000 / screen.width(), r.top * 1000 / screen.height(), r.right * 1000 / screen.width(), r.bottom * 1000 / screen.height())
            val secret = n.isPassword || secretInput(n.inputType)
            return Node(
                cls = n.className?.toString().orEmpty(),
                text = if (secret) "" else n.text?.toString().orEmpty(),
                desc = n.contentDescription?.toString().orEmpty(),
                hint = n.hintText?.toString().orEmpty(),
                key = n.viewIdResourceName?.substringAfter(":id/").orEmpty(),
                box = box,
                clickable = n.isClickable, longClickable = n.isLongClickable, editable = n.isEditable, password = secret,
                checkable = n.isCheckable,
                checked = n.isCheckable && isOn(n),
                selected = n.isSelected, focused = n.isFocused, enabled = n.isEnabled, scrollable = n.isScrollable, heading = n.isHeadingNow(),
                children = (0 until n.childCount).mapNotNull { i -> n.getChild(i)?.let { node(it, depth + 1) } },
                ref = n,
            )
        }
        return ScreenText.of(app, pkg, title, (above + root).mapNotNull { node(it, 0) })
    }

    private fun isOn(n: AccessibilityNodeInfo): Boolean =
        if (Build.VERSION.SDK_INT >= 36) n.checked == AccessibilityNodeInfo.CHECKED_STATE_TRUE else @Suppress("DEPRECATION") n.isChecked

    private fun AccessibilityNodeInfo.isHeadingNow() = Build.VERSION.SDK_INT >= 28 && isHeading

    private fun label(pkg: String): String = try {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
    } catch (e: android.content.pm.PackageManager.NameNotFoundException) { pkg }

    private fun size(): Rect {
        val wm = getSystemService(WindowManager::class.java)
        if (Build.VERSION.SDK_INT >= 30) return wm.maximumWindowMetrics.bounds
        val p = android.graphics.Point()
        @Suppress("DEPRECATION") wm.defaultDisplay.getRealSize(p)
        return Rect(0, 0, p.x, p.y)
    }

    val locked: Boolean get() = getSystemService(KeyguardManager::class.java).isKeyguardLocked
    val awake: Boolean get() = getSystemService(PowerManager::class.java).isInteractive

    // ---- hands -------------------------------------------------------------

    /** Presses one thing the way its app expects it; a finger on its middle where the app offers nothing. */
    suspend fun press(item: Item, long: Boolean): Boolean {
        val node = item.node
        val info = node.ref as? AccessibilityNodeInfo
        val offered = if (long) node.longClickable else node.clickable
        if (offered && info?.performAction(if (long) AccessibilityNodeInfo.ACTION_LONG_CLICK else AccessibilityNodeInfo.ACTION_CLICK) == true) return true
        return touch(item.box.x, item.box.y, long)
    }

    suspend fun touch(x: Int, y: Int, long: Boolean): Boolean = stroke(x, y, x, y, if (long) 700 else 60)

    private suspend fun stroke(x1: Int, y1: Int, x2: Int, y2: Int, ms: Long): Boolean {
        val s = size()
        fun px(v: Int, most: Int) = (v * most / 1000f).coerceIn(1f, most - 2f)
        val path = Path().apply {
            moveTo(px(x1, s.width()), px(y1, s.height()))
            if (x1 != x2 || y1 != y2) lineTo(px(x2, s.width()), px(y2, s.height()))
        }
        val gesture = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, ms)).build()
        return withTimeoutOrNull(ms + 1_500) {
            suspendCancellableCoroutine { c ->
                val sent = dispatchGesture(gesture, object : GestureResultCallback() {
                    override fun onCompleted(g: GestureDescription?) { if (c.isActive) c.resume(true) }
                    override fun onCancelled(g: GestureDescription?) { if (c.isActive) c.resume(false) }
                }, null)
                if (!sent && c.isActive) c.resume(false)
            }
        } ?: false
    }

    /** Puts [text] into a field. False when the app did not take it. */
    suspend fun fill(item: Item, text: String, add: Boolean): Boolean {
        val info = item.node.ref as? AccessibilityNodeInfo ?: return false
        if (!item.node.focused && !info.performAction(AccessibilityNodeInfo.ACTION_FOCUS)) press(item, false)
        val all = if (add && item.value != null) item.node.text + text else text
        val put = Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, all) }
        if (!info.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, put)) return false
        delay(60)
        // some apps say yes and change nothing
        return !info.refresh() || info.text?.toString().orEmpty().let { it == all || it.trim() == all.trim() || it.isNotEmpty() && all.startsWith(it) }
    }

    /** The key at the lower right of the keyboard: search, go, send. */
    fun enter(item: Item): Boolean = Build.VERSION.SDK_INT >= 30 &&
        (item.node.ref as? AccessibilityNodeInfo)?.performAction(AccessibilityAction.ACTION_IME_ENTER.id) == true

    /** Shows what lies further [down], up, left or right in the list or page around [near], or in the largest one. */
    suspend fun scroll(screen: ScreenText, direction: String, near: Item?): Boolean {
        val area = screen.scrolls.filter { near == null || it.box.holds(near.box.x, near.box.y) }.let { all -> if (near == null) all.maxByOrNull { it.box.area } else all.minByOrNull { it.box.area } }
        val action = when (direction) {
            "up" -> AccessibilityAction.ACTION_SCROLL_UP
            "left" -> AccessibilityAction.ACTION_SCROLL_LEFT
            "right" -> AccessibilityAction.ACTION_SCROLL_RIGHT
            else -> AccessibilityAction.ACTION_SCROLL_DOWN
        }
        val info = area?.ref as? AccessibilityNodeInfo
        if (info != null && action in info.actionList && info.performAction(action.id)) return true
        val b = area?.box ?: Box(0, 100, 1000, 900)
        // a finger's way across the middle, away from the edges, where Android has gestures of its own
        val (high, low) = way(b.t, b.b)
        val (left, right) = way(b.l, b.r)
        return when (direction) {
            "up" -> stroke(b.x, high, b.x, low, 300)
            "left" -> stroke(left, b.y, right, b.y, 300)
            "right" -> stroke(right, b.y, left, b.y, 300)
            else -> stroke(b.x, low, b.x, high, 300)
        }
    }

    /** From where to where a finger moves inside a list that reaches from [from] to [to]. */
    private fun way(from: Int, to: Int): Pair<Int, Int> {
        val part = (to - from) / 4
        val (a, b) = maxOf(from + part, 120) to minOf(to - part, 880)
        return if (a < b) a to b else from + part to to - part
    }

    companion object {
        private const val SYSTEM_UI = "com.android.systemui"
        private const val MAX_NODES = 2_500
        private const val MAX_DEPTH = 60
        private const val WORKING = AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED or AccessibilityEvent.TYPE_WINDOWS_CHANGED or
            AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED or AccessibilityEvent.TYPE_VIEW_SCROLLED or AccessibilityEvent.TYPE_VIEW_TEXT_CHANGED or
            AccessibilityEvent.TYPE_VIEW_CLICKED or AccessibilityEvent.TYPE_VIEW_FOCUSED or AccessibilityEvent.TYPE_VIEW_SELECTED

        /** The running service; null while it is switched off. */
        @Volatile var live: ControlService? = null
            private set
        private val state = MutableStateFlow(false)
        val on: StateFlow<Boolean> = state

        private fun secretInput(type: Int): Boolean {
            val variation = type and InputType.TYPE_MASK_VARIATION
            return when (type and InputType.TYPE_MASK_CLASS) {
                InputType.TYPE_CLASS_TEXT -> variation == InputType.TYPE_TEXT_VARIATION_PASSWORD || variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
                InputType.TYPE_CLASS_NUMBER -> variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD
                else -> false
            }
        }
    }
}
