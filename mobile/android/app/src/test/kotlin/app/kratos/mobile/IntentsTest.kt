package app.kratos.mobile

import app.kratos.mobile.brain.Intents
import app.kratos.mobile.brain.LocalAction as L
import org.junit.Assert.*
import org.junit.Test

class IntentsTest {
    private fun p(s: String) = Intents.parse(s)

    private fun each(vararg cases: Pair<String, L?>) {
        for ((text, want) in cases) assertEquals(text, want, p(text))
    }

    @Test fun english() = each(
        "Open Chrome" to L.OpenApp("chrome"),
        "please open the WhatsApp app" to L.OpenApp("whatsapp"),
        "call 98765 43210" to L.Dial("9876543210", null),
        "call mom" to L.Dial(null, "mom"),
        "set a timer for 5 minutes" to L.Timer(300),
        "timer 1 hour 30 minutes" to L.Timer(5400),
        "set a timer for half an hour" to L.Timer(1800),
        "set alarm for 7 am" to L.Alarm(7, 0),
        "alarm at 7:30 pm" to L.Alarm(19, 30),
        "alarm 12:15 am" to L.Alarm(0, 15),
        "wake me in 20 minutes" to L.Timer(1200),
        "turn on the torch" to L.Torch(true),
        "torch off" to L.Torch(false),
        "set volume to 40" to L.Volume(40, 0),
        "mute volume" to L.Volume(0, 0),
        "volume up" to L.Volume(null, 15),
        "what's my battery" to L.Battery,
        "how much battery is left" to L.Battery,
        "open youtube.com" to L.OpenUrl("https://youtube.com"),
        "open https://example.com/watch?v=Ab&t=3" to L.OpenUrl("https://example.com/watch?v=Ab&t=3"),
        "search best pizza near me" to L.Search("best pizza near me"),
        "search for flashlight reviews" to L.Search("flashlight reviews"),
        "navigate to the airport" to L.Navigate("the airport"),
        "play lofi beats on youtube" to L.Play("lofi beats"),
        "open wifi settings" to L.Settings("wifi"),
        "open settings" to L.Settings("general"),
        "what time is it" to L.Time,
        "what's the date today" to L.Date,
        "help" to L.Help,
    )

    @Test fun hinglish() = each(
        "chrome kholo" to L.OpenApp("chrome"),
        "camera khol do" to L.OpenApp("camera"),
        "mummy ko call karo" to L.Dial(null, "mummy"),
        "10 minute ka timer lagao" to L.Timer(600),
        "do minute ka timer lagao" to L.Timer(120),
        "subah 6 baje alarm laga do" to L.Alarm(6, 0),
        "raat 8 baje ka alarm" to L.Alarm(20, 0),
        "raat 12 baje ka alarm" to L.Alarm(0, 0),
        "raat 2 baje ka alarm" to L.Alarm(2, 0),
        "saade 7 baje alarm" to L.Alarm(7, 30),
        "paune 7 baje alarm" to L.Alarm(6, 45),
        "torch chalu karo" to L.Torch(true),
        "torch band karo" to L.Torch(false),
        "awaaz badhao volume" to L.Volume(null, 15),
        "volume kam karo" to L.Volume(null, -15),
        "battery kitni hai" to L.Battery,
        "phone ki battery" to L.Battery,
        "mausam search karo" to L.Search("mausam"),
        "bluetooth settings kholo" to L.Settings("bluetooth"),
        "kitne baje hain" to L.Time,
        "aaj ki tareekh" to L.Date,
        "टॉर्च चालू करो" to L.Torch(true),
        "क्रोम खोलो" to L.OpenApp("chrome"),
        "कितने बजे" to L.Time,
    )

    /** Sentences that mention a switch but are not asking for it. */
    @Test fun leftForTheModel() {
        for (s in listOf(
            "tell me a joke", "", "what is a torch", "how do I save battery on my phone", "why is my phone volume so low",
            "how to set an alarm", "aaj ka mausam kaisa hai", "cancel the 7 am alarm", "7 baje ka alarm band karo",
            "open youtube and search cats", "flash sale kab hai", "explain what a timer does",
        )) assertNull(s, p(s))
    }

    @Test fun arithmetic() {
        fun calc(s: String) = (p(s) as? L.Calc)?.result
        assertEquals("84.", calc("what is 12 x 7"))
        assertEquals("36.", calc("15% of 240"))
        assertEquals("22.5.", calc("90 divided by 4"))
        assertEquals("14.", calc("2 + 3 * 4"))
        assertEquals("20.", calc("(2+3)*4"))
        assertEquals("I cannot divide by zero.", calc("5 / 0"))
        assertNull(calc("call 98765 43210"))
        assertNull(calc("42"))
        assertNull(calc("2 +"))
    }

    @Test fun dialerCodesCannotBeDialled() {
        assertEquals("06", Intents.dialable("*#06#"))
        assertEquals("+919876543210", Intents.dialable("+91 98765-43210"))
        assertEquals("", Intents.dialable(null))
    }

    @Test fun onlySafeLinks() {
        for (u in listOf("https://a.com", "tel:123", "mailto:a@b.c", "geo:1,2")) assertTrue(u, Intents.safeUrl(u))
        for (u in listOf("javascript:alert(1)", "file:///sdcard/x", "intent://x#Intent;end", "content://x", "ftp://x", "http:// x")) assertFalse(u, Intents.safeUrl(u))
    }
}
