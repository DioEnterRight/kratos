package app.kratos.mobile.control

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.AccessibilityServiceInfo
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.content.Intent
import android.graphics.Path
import android.graphics.Rect
import android.net.Uri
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
        if (shut(pkg, "$app $title")) return ScreenText.hidden(app, pkg, Hidden.Private)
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
        val pages = (above + root).mapNotNull { node(it, 0) }
        if (PrivateApps.hidesPage(pages.asSequence().flatMap { it.all }.map { "${it.text} ${it.desc}" })) return ScreenText.hidden(app, pkg, Hidden.Private)
        return ScreenText.of(app, pkg, title, pages)
    }

    private fun shut(pkg: String, name: String): Boolean = PrivateApps.hides(pkg, name, keepers())

    private var keeping: Pair<Long, Set<String>>? = null

    /** The apps on this phone that pay by UPI, fill in passwords or keep them. Looked up again every minute: one may be new. */
    private fun keepers(): Set<String> {
        val now = SystemClock.elapsedRealtime()
        keeping?.let { (at, set) -> if (now - at < 60_000) return set }
        val pm = packageManager
        val pay = pm.queryIntentActivities(Intent(Intent.ACTION_VIEW, Uri.parse("upi://pay")), 0).map { it.activityInfo.packageName }
        val fill = listOf("android.service.autofill.AutofillService", "android.service.credentials.CredentialProviderService")
            .flatMap { a -> pm.queryIntentServices(Intent(a), 0).map { it.serviceInfo.packageName } }
        return PrivateApps.keepers(pay + fill).also { keeping = now to it }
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

    // Each of these answers null when it was done, else the reason. [may] is asked right before anything is
    // touched: a lock, a Stop or a request that was called off counts up to the last moment.

    /** Presses one thing the way its app expects it; a finger on its middle only where the app offers nothing. */
    suspend fun press(item: Item, long: Boolean, pkg: String, may: suspend () -> Boolean): String? {
        val node = item.node
        val info = node.ref as? AccessibilityNodeInfo
        if (!(if (long) node.longClickable else node.clickable)) return touch(item.box.x, item.box.y, long, pkg, may)
        if (!may()) return STOPPED
        // offered and refused: a finger there would do something the app did not say
        return if (info?.performAction(if (long) AccessibilityNodeInfo.ACTION_LONG_CLICK else AccessibilityNodeInfo.ACTION_CLICK) == true) null else "no_press"
    }

    suspend fun touch(x: Int, y: Int, long: Boolean, pkg: String, may: suspend () -> Boolean): String? =
        if (!free(x, y, pkg)) "covered" else stroke(x, y, x, y, if (long) 700 else 60, pkg, may)

    private fun px(v: Int, most: Int) = (v * most / 1000f).coerceIn(1f, most - 2f)

    /** What lies on top at this point is the app that was judged. */
    private fun free(x: Int, y: Int, pkg: String): Boolean {
        val s = size()
        val panes = windows.map { w ->
            val r = Rect().also { w.getBoundsInScreen(it) }
            Pane(w.root?.packageName?.toString(), w.layer) { px, py -> r.contains(px, py) }
        }
        return touches(panes, px(x, s.width()).toInt(), px(y, s.height()).toInt(), pkg) { shut(it, label(it)) }
    }

    private suspend fun stroke(x1: Int, y1: Int, x2: Int, y2: Int, ms: Long, pkg: String, may: suspend () -> Boolean): String? {
        val s = size()
        val path = Path().apply {
            moveTo(px(x1, s.width()), px(y1, s.height()))
            if (x1 != x2 || y1 != y2) lineTo(px(x2, s.width()), px(y2, s.height()))
        }
        val gesture = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, ms)).build()
        if (!may()) return STOPPED
        if (!free(x1, y1, pkg) || !free(x2, y2, pkg)) return "covered"
        val done = withTimeoutOrNull(ms + 1_500) {
            suspendCancellableCoroutine { c ->
                val sent = dispatchGesture(gesture, object : GestureResultCallback() {
                    override fun onCompleted(g: GestureDescription?) { if (c.isActive) c.resume(true) }
                    override fun onCancelled(g: GestureDescription?) { if (c.isActive) c.resume(false) }
                }, null)
                if (!sent && c.isActive) c.resume(false)
            }
        }
        return if (done == true) null else "no_press"
    }

    /** Puts [text] into a field. */
    suspend fun fill(item: Item, text: String, add: Boolean, pkg: String, may: suspend () -> Boolean): String? {
        val info = item.node.ref as? AccessibilityNodeInfo ?: return "no_text"
        if (!may()) return STOPPED
        if (!item.node.focused && !info.performAction(AccessibilityNodeInfo.ACTION_FOCUS)) press(item, false, pkg, may)?.let { return it }
        val all = if (add && item.value != null) item.node.text + text else text
        val put = Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, all) }
        if (!may()) return STOPPED
        if (!info.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, put)) return "no_text"
        delay(60)
        // some apps say yes and change nothing
        val now = if (info.refresh()) info.text?.toString().orEmpty() else return null
        return if (now.trim() == all.trim() || now.isNotEmpty() && all.startsWith(now)) null else "no_text"
    }

    /** The key at the lower right of the keyboard: search, go, send. */
    suspend fun enter(item: Item, may: suspend () -> Boolean): String? {
        if (Build.VERSION.SDK_INT < 30) return "no_enter"
        if (!may()) return STOPPED
        return if ((item.node.ref as? AccessibilityNodeInfo)?.performAction(AccessibilityAction.ACTION_IME_ENTER.id) == true) null else "no_enter"
    }

    suspend fun global(action: Int, may: suspend () -> Boolean): String? = if (!may()) STOPPED else if (performGlobalAction(action)) null else "failed"

    /** Shows what lies further down, up, left or right in the list or page around [near], or in the largest one. */
    suspend fun scroll(screen: ScreenText, direction: String, near: Item?, pkg: String, may: suspend () -> Boolean): String? {
        val sideways = direction == "left" || direction == "right"
        val around = screen.scrolls.filter { near == null || it.box.holds(near.box.x, near.box.y) }
        val infos = around.sortedBy { if (near == null) -it.box.area else it.box.area }.map { it to it.ref as? AccessibilityNodeInfo }
        val wanted = when (direction) {
            "up" -> listOf(AccessibilityAction.ACTION_SCROLL_UP)
            "left" -> listOfNotNull(AccessibilityAction.ACTION_SCROLL_LEFT, if (Build.VERSION.SDK_INT >= 29) AccessibilityAction.ACTION_PAGE_LEFT else null)
            "right" -> listOfNotNull(AccessibilityAction.ACTION_SCROLL_RIGHT, if (Build.VERSION.SDK_INT >= 29) AccessibilityAction.ACTION_PAGE_RIGHT else null)
            else -> listOf(AccessibilityAction.ACTION_SCROLL_DOWN)
        }
        for ((node, info) in infos) {
            // older lists only know "on" and "back": sideways that is only meant by one that lies on its side
            val old = if (!sideways) null else if (!liesSideways(node, info)) null else if (direction == "right") AccessibilityAction.ACTION_SCROLL_FORWARD else AccessibilityAction.ACTION_SCROLL_BACKWARD
            val action = (wanted + listOfNotNull(old)).firstOrNull { info != null && it in info.actionList } ?: continue
            if (!may()) return STOPPED
            if (info?.performAction(action.id) == true) return null
        }
        // a finger that moves sideways can also throw a message or a mail away: only the app's own way counts there
        if (sideways) return "no_scroll"
        val b = infos.firstOrNull()?.first?.box ?: Box(0, 100, 1000, 900)
        val (high, low) = way(b.t, b.b)
        // the keyboard may lie over the lower part
        val end = listOf(100, 75, 50).map { high + (low - high) * it / 100 }.firstOrNull { free(b.x, it, pkg) } ?: return "covered"
        return if (direction == "up") stroke(b.x, high, b.x, end, 300, pkg, may) else stroke(b.x, end, b.x, high, 300, pkg, may)
    }

    private fun liesSideways(node: Node, info: AccessibilityNodeInfo?): Boolean =
        "Horizontal" in node.cls || "Pager" in node.cls || info?.collectionInfo?.let { it.rowCount == 1 && it.columnCount > 1 } == true

    /** From where to where a finger moves inside a list that reaches from [from] to [to]. */
    private fun way(from: Int, to: Int): Pair<Int, Int> {
        val part = (to - from) / 4
        val (a, b) = maxOf(from + part, 120) to minOf(to - part, 880)
        return if (a < b) a to b else from + part to to - part
    }

    companion object {
        private const val SYSTEM_UI = "com.android.systemui"
        private const val STOPPED = "stopped"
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
