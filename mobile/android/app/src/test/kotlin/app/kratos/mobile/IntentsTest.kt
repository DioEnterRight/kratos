package app.kratos.mobile

import app.kratos.mobile.brain.Intents
import app.kratos.mobile.brain.LocalAction as L
import org.junit.Assert.*
import org.junit.Test

class IntentsTest {
    private fun p(s: String) = Intents.parse(s)

    @Test fun english() {
        assertEquals(L.OpenApp("chrome"), p("Open Chrome"))
        assertEquals(L.OpenApp("whatsapp"), p("please open the WhatsApp app"))
        assertEquals(L.Dial("9876543210", null), p("call 98765 43210"))
        assertEquals(L.Dial(null, "mom"), p("call mom"))
        assertEquals(L.Timer(300), p("set a timer for 5 minutes"))
        assertEquals(L.Timer(5400), p("timer 1 hour 30 minutes"))
        assertEquals(L.Alarm(7, 0), p("set alarm for 7 am"))
        assertEquals(L.Alarm(19, 30), p("alarm at 7:30 pm"))
        assertEquals(L.Alarm(0, 15), p("alarm 12:15 am"))
        assertEquals(L.Torch(true), p("turn on the torch"))
        assertEquals(L.Torch(false), p("torch off"))
        assertEquals(L.Volume(40, 0), p("set volume to 40"))
        assertEquals(L.Volume(0, 0), p("mute volume"))
        assertEquals(L.Volume(null, 15), p("volume up"))
        assertEquals(L.Battery, p("what's my battery"))
        assertEquals(L.OpenUrl("https://youtube.com"), p("open youtube.com"))
        assertEquals(L.Search("best pizza near me"), p("search best pizza near me"))
        assertEquals(L.Settings("wifi"), p("open wifi settings"))
        assertEquals(L.Settings("general"), p("open settings"))
        assertEquals(L.Time, p("what time is it"))
        assertEquals(L.Date, p("what's the date today"))
    }

    @Test fun hinglish() {
        assertEquals(L.OpenApp("chrome"), p("chrome kholo"))
        assertEquals(L.OpenApp("camera"), p("camera khol do"))
        assertEquals(L.Dial(null, "mummy"), p("mummy ko call karo"))
        assertEquals(L.Timer(600), p("10 minute ka timer lagao"))
        assertEquals(L.Alarm(6, 0), p("subah 6 baje alarm laga do"))
        assertEquals(L.Alarm(20, 0), p("raat 8 baje ka alarm"))
        assertEquals(L.Torch(true), p("torch chalu karo"))
        assertEquals(L.Torch(false), p("torch band karo"))
        assertEquals(L.Volume(null, 15), p("awaaz badhao volume"))
        assertEquals(L.Volume(null, -15), p("volume kam karo"))
        assertEquals(L.Battery, p("battery kitni hai"))
        assertEquals(L.Search("mausam"), p("mausam search karo"))
        assertEquals(L.Settings("bluetooth"), p("bluetooth settings kholo"))
        assertEquals(L.Time, p("kitne baje hain"))
        assertEquals(L.Date, p("aaj ki tareekh"))
        assertEquals(L.Torch(true), p("टॉर्च चालू करो"))
    }

    @Test fun unknownAndUnsafe() {
        assertNull(p("tell me a joke"))
        assertNull(p(""))
        assertTrue(Intents.safeUrl("https://a.com")); assertTrue(Intents.safeUrl("tel:123")); assertTrue(Intents.safeUrl("mailto:a@b.c")); assertTrue(Intents.safeUrl("geo:1,2"))
        for (u in listOf("javascript:alert(1)", "file:///sdcard/x", "intent://x#Intent;end", "content://x", "ftp://x", "http:// x")) assertFalse(u, Intents.safeUrl(u))
    }
}
