package app.kratos.mobile

import app.kratos.mobile.control.Box
import app.kratos.mobile.control.Hidden
import app.kratos.mobile.control.Node
import app.kratos.mobile.control.PASSWORD_FIELD
import app.kratos.mobile.control.Pane
import app.kratos.mobile.control.Pin
import app.kratos.mobile.control.PrivateApps
import app.kratos.mobile.control.Refusal
import app.kratos.mobile.control.ScreenText
import app.kratos.mobile.control.asksForSecret
import app.kratos.mobile.control.refusal
import app.kratos.mobile.control.settled
import app.kratos.mobile.control.touches
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenTextTest {
    private fun row(top: Int, high: Int = 80) = Box(0, top, 1000, top + high)
    private fun text(s: String, top: Int = 0) = Node(cls = "android.widget.TextView", text = s, box = row(top, 30))
    private fun button(s: String, top: Int = 0) = Node(cls = "android.widget.Button", text = s, clickable = true, box = row(top))
    private fun screen(vararg nodes: Node) = ScreenText.of("Chat", "org.example.chat", "Chats", listOf(Node(children = nodes.toList())))
    private fun lines(s: ScreenText) = s.items.map { "${it.role} ${it.text}" }
    private fun pin(s: ScreenText, n: Int) = Pin.from(JSONObject(s.items[n].json().toString()))!!

    @Test fun aChatListReadsLikeItLooks() {
        val chat = Node(
            cls = "android.widget.RelativeLayout", clickable = true, longClickable = true, box = row(200),
            children = listOf(
                Node(cls = "android.widget.ImageView", desc = "Photo of Ada", clickable = true, box = Box(0, 200, 150, 280)),
                Node(children = listOf(text("Ada", 200), text("See you at eight", 240))),
                text("20:15", 200),
            ),
        )
        val s = screen(
            Node(text = "Chats", heading = true, box = row(50)),
            Node(cls = "android.widget.ImageButton", desc = "New chat", clickable = true, box = row(100)),
            chat,
            Node(cls = "android.widget.TextView", text = "End-to-end encrypted", box = row(900)),
        )
        assertEquals(
            listOf("heading Chats", "button New chat", "item Ada, See you at eight, 20:15", "button Photo of Ada", "text End-to-end encrypted"),
            lines(s),
        )
    }

    /** One pressable layout around everything must not turn the page into a single line. */
    @Test fun aPageThatCanBePressedIsStillListedInParts() {
        val page = Node(clickable = true, box = Box(0, 0, 1000, 1000), children = listOf(text("Title", 10), button("Save", 800)))
        assertEquals(listOf("text Title", "button Save"), lines(screen(page)))
    }

    @Test fun statesAndNamelessButtonsAreSaid() {
        val s = screen(
            Node(cls = "android.widget.Switch", text = "Wi-Fi", clickable = true, checkable = true, checked = true, box = row(0)),
            Node(cls = "android.widget.ImageButton", key = "menu_search", clickable = true, box = row(100)),
            Node(cls = "android.widget.Button", text = "Next", clickable = true, enabled = false, box = row(200)),
            Node(cls = "android.widget.EditText", hint = "Message", text = "Message", editable = true, focused = true, box = row(300)),
            Node(cls = "android.widget.EditText", hint = "Name", text = "Ada", editable = true, box = row(400)),
        )
        assertEquals(listOf("switch Wi-Fi", "button menu search", "button Next", "field Message", "field Name"), lines(s))
        assertEquals(listOf(listOf("on"), listOf("unnamed"), listOf("greyed out"), listOf("focused"), emptyList()), s.items.map { it.state })
        assertEquals(listOf(null, "Ada"), s.items.drop(3).map { it.value })
        assertSame(s.items[3], s.focusedField)
    }

    @Test fun aPasswordNeverLeavesThePhone() {
        val s = screen(
            Node(cls = "android.widget.EditText", hint = "Your password", text = "hunter2", editable = true, password = true, box = row(0)),
            // shown in clear by the app's own eye button: only its name still says what it is
            Node(cls = "android.widget.EditText", key = "login_password", text = "hunter2", editable = true, box = row(100)),
            Node(cls = "android.widget.EditText", hint = "PIN", text = "4711", editable = true, box = row(200)),
        )
        assertEquals(List(3) { PASSWORD_FIELD }, s.items.map { it.text })
        val sent = s.json().toString()
        assertFalse(sent, "hunter2" in sent || "4711" in sent)
        for (field in listOf("Passwort", "CVV", "Enter PIN", "Passcode", "पासवर्ड")) assertTrue(field, asksForSecret(field, "", ""))
        for (field in listOf("Message", "Search", "PIN code", "Pincode", "Shipping address", "Opinion")) assertFalse(field, asksForSecret(field, "", ""))
    }

    @Test fun aNumberFitsOnlyWhatThePcSaw() {
        val before = screen(button("Ada", 100), button("Bob", 200), button("Call", 300), button("Call", 400))
        // the list moved a little, and one entry far: still the same things
        val moved = screen(button("Bob", 700), button("Ada", 120), button("Call", 300), button("Call", 400))
        assertEquals("Ada", moved.find(pin(before, 0))?.text)
        assertSame(moved.items[0], moved.find(pin(before, 1)))
        assertSame("two with one name: the place decides", moved.items[3], moved.find(pin(before, 3)))
        val other = screen(button("Settings", 100), button("Call", 300))
        assertNull("gone", other.find(pin(before, 0)))
        assertSame(other.items[1], other.find(pin(before, 2)))
        assertNull("both moved: nobody can tell which", screen(button("Call", 600), button("Call", 700)).find(pin(before, 2)))
        val nameless = Node(cls = "android.widget.ImageButton", clickable = true, box = row(100))
        val gone = Node(cls = "android.widget.ImageButton", clickable = true, box = row(600))
        assertNull("without a name only the place counts", screen(gone).find(pin(screen(nameless), 0)))
        assertNull(Pin.from(null))
        assertNull(Pin.from(JSONObject("""{"role":"button","text":"x"}""")))
    }

    /** Two dialogs of one app can have the same "OK" in the same place. */
    @Test fun okIsOnlyPressedInTheDialogThatWasSeen() {
        val rate = screen(text("Rate this app"), button("OK", 500))
        val delete = screen(text("Delete the chat?"), button("OK", 500))
        assertNotNull(delete.find(pin(rate, 1)))
        val app = "org.example.chat"
        for (held in listOf(true, false)) {
            assertTrue(rate.fits(app, rate.mark, held))
            assertFalse(delete.fits(app, rate.mark, held))
            assertFalse("another app", rate.fits("org.example.other", rate.mark, held))
            assertFalse("no app never means any app", rate.fits("", rate.mark, held))
        }
        assertTrue("a plain tap goes by the thing itself", delete.fits(app, "", false))
        assertFalse("a step from a card names its page", delete.fits(app, "", true))
        assertEquals(rate.mark, rate.json().getString("mark"))
        fun chat(status: String) = screen(button("Ada", 50), text(status, 80), button("Send", 900))
        assertEquals("a status that comes and goes is no new page", chat("online").mark, chat("last seen today at 9:41").mark)
        assertEquals(chat("typing…").mark, chat("20:15").mark)
        assertNotEquals(chat("online").mark, chat("Delete the chat?").mark)
    }

    /** What pays or keeps passwords says so to Android, whatever it is called. */
    @Test fun appsThatPayOrFillInPasswordsStayShut() {
        val offered = listOf("com.example.shopandpay", "com.whatsapp", "com.whatsapp.w4b", "org.mozilla.firefox", "com.example.vault", "com.android.chrome")
        val keepers = PrivateApps.keepers(offered)
        assertEquals(setOf("com.example.shopandpay", "com.example.vault"), keepers)
        assertTrue(PrivateApps.hides("com.example.vault", "Notes", keepers))
        assertFalse("WhatsApp also takes payment links", PrivateApps.hides("com.whatsapp", "WhatsApp", keepers))
        assertTrue(PrivateApps.hides("com.android.credentialmanager", "", emptySet()))
        assertTrue(PrivateApps.hidesPage(sequenceOf("Ada", "ENTER 6-DIGIT UPI PIN")))
        assertFalse(PrivateApps.hidesPage(sequenceOf("Pin this chat", "UPI payments")))
    }

    /** The finger lands on what lies on top, not on what was read below it. */
    @Test fun aFingerOnlyTouchesTheAppItWasMeantFor() {
        fun pane(pkg: String?, layer: Int, top: Int, bottom: Int) = Pane(pkg, layer) { _, y -> y in top until bottom }
        val chat = pane("com.whatsapp", 1, 0, 2000)
        val never = { _: String -> false }
        assertTrue(touches(listOf(chat), 500, 900, "com.whatsapp", never))
        val panes = listOf(chat, pane("com.android.systemui", 9, 0, 300), pane("com.example.keyboard", 5, 1400, 2000), pane(null, 7, 1000, 1100))
        assertTrue(touches(panes, 500, 900, "com.whatsapp", never))
        assertFalse("a message slid in", touches(panes, 500, 200, "com.whatsapp", never))
        assertFalse("the keyboard", touches(panes, 500, 1500, "com.whatsapp", never))
        assertFalse("a window that does not say whose it is", touches(panes, 500, 1050, "com.whatsapp", never))
        assertFalse("beside every window", touches(panes, 500, 5000, "com.whatsapp", never))
        val split = listOf(pane("com.whatsapp", 1, 0, 1000), pane("org.example.bank", 1, 1000, 2000))
        assertFalse(touches(split, 500, 1500, "com.whatsapp", never))
        assertFalse("shut", touches(split, 500, 1500, "org.example.bank") { it == "org.example.bank" })
    }

    /** A row with a switch in it is that switch: a press on the row turns it. */
    @Test fun aRowSaysWhatAPressOnItTurns() {
        val switch = Node(cls = "android.widget.Switch", checkable = true, checked = true, box = Box(850, 100, 950, 180))
        val s = screen(
            Node(cls = "android.widget.LinearLayout", clickable = true, box = row(100), children = listOf(text("USB debugging", 100), switch)),
            Node(cls = "android.widget.LinearLayout", clickable = true, box = row(300), children = listOf(text("About phone", 300))),
            Node(cls = "android.widget.ImageButton", key = "0_resource_name_obfuscated", clickable = true, box = Box(0, 500, 90, 580)),
            Node(cls = "android.widget.ImageButton", key = "fab", clickable = true, box = Box(0, 600, 90, 680)),
        )
        assertEquals(listOf("switch USB debugging", "item About phone", "button ", "button fab"), lines(s))
        assertEquals(listOf(listOf("on"), emptyList(), listOf("unnamed"), listOf("unnamed")), s.items.map { it.state })
    }

    @Test fun aPointFindsTheSmallestThingThere() {
        val s = screen(Node(clickable = true, box = row(100, 200), children = listOf(text("Ada", 120), Node(cls = "android.widget.ImageButton", desc = "Call Ada", clickable = true, box = Box(800, 120, 950, 200)))))
        assertEquals("Call Ada", s.at(850, 150)?.text)
        assertEquals("Ada", s.at(100, 130)?.text)
        assertNull(s.at(500, 900))
    }

    @Test fun aChangeIsSeen() {
        assertEquals(screen(button("Ada")).print, screen(button("Ada")).print)
        assertNotEquals(screen(button("Ada")).print, screen(button("Bob")).print)
        fun wifi(on: Boolean) = screen(Node(cls = "android.widget.Switch", text = "Wi-Fi", checkable = true, checked = on, clickable = true))
        assertNotEquals(wifi(true).print, wifi(false).print)
    }

    @Test fun anEndlessPageIsCutAndSaysSo() {
        val s = screen(*Array(300) { button("Row $it", it * 3) })
        assertEquals(140, s.items.size)
        assertEquals(160, s.json().getInt("more"))
        assertEquals(300, screen(text("x".repeat(5_000))).items[0].text.length)
    }

    @Test fun theLockGoesBeforeEverything() {
        fun why(locked: Boolean = false, awake: Boolean = true, on: Boolean = true, sign: Boolean = true, stopped: Boolean = false) = refusal(locked, awake, on, sign, stopped)
        assertEquals(Refusal.Locked, why(locked = true))
        assertEquals(Refusal.Locked, why(locked = true, on = false, sign = false, stopped = true))
        assertEquals(Refusal.Asleep, why(awake = false))
        assertEquals("locked", Refusal.Asleep.code)
        assertEquals(Refusal.Off, why(on = false))
        assertEquals("no notification, so no sign and no Stop", Refusal.NoSign, why(sign = false))
        assertEquals(Refusal.Stopped, why(stopped = true))
        assertNull(why())
    }

    @Test fun bankAndPasswordAppsStayShut() {
        for ((pkg, name) in listOf(
            "com.snapwork.hdfc" to "HDFC", "com.example.axisbank" to "Mobile", "org.example.app" to "City Bank", "net.example.pay" to "Paytm",
            "com.x8bit.bitwarden" to "Bitwarden", "com.google.android.apps.authenticator2" to "Authenticator", "de.example" to "Sparkasse", "a.b" to "Password Manager",
        )) assertTrue("$pkg $name", PrivateApps.hides(pkg, name))
        for ((pkg, name) in listOf("com.whatsapp" to "WhatsApp", "com.android.settings" to "Settings", "com.example.shop" to "Powerbank shop", "com.google.android.youtube" to "YouTube", "org.example.notes" to "Notes"))
            assertFalse("$pkg $name", PrivateApps.hides(pkg, name))
        val sent = ScreenText.hidden("City Bank", "org.example", Hidden.Private).json()
        assertEquals(0, sent.getJSONArray("items").length())
        assertEquals("private", sent.getString("hidden"))
    }

    @Test fun aStepWaitsForAQuietScreenButNotForever() {
        assertFalse("nothing moved yet", settled(start = 1_000, last = 0, now = 1_300))
        assertTrue("nothing moves at all", settled(start = 1_000, last = 0, now = 1_600))
        assertFalse(settled(start = 1_000, last = 1_500, now = 1_700))
        assertTrue(settled(start = 1_000, last = 1_500, now = 1_800))
        assertTrue("a film never stops", settled(start = 1_000, last = 3_499, now = 3_500))
    }
}
