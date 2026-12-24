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
        "open WhatsApp please" to L.OpenApp("whatsapp"),
        "torch" to L.Torch(true),
        "turn off my phone's flashlight" to L.Torch(false),
        "increase the volume by 10" to L.Volume(null, 10),
        "volume down by 20" to L.Volume(null, -20),
        "turn the volume up to 80" to L.Volume(80, 0),
        "reduce the volume" to L.Volume(null, -15),
        "raise the volume a little" to L.Volume(null, 15),
        "volume off" to L.Volume(0, 0),
        "what is the volume" to L.Volume(null, 0),
        "set a timer for an hour and a half" to L.Timer(5400),
        "set a one and a half hour timer" to L.Timer(5400),
        "timer for 2 and a half minutes" to L.Timer(150),
        "timer for twenty five minutes" to L.Timer(1500),
        "timer for 1 hour and half an hour" to L.Timer(5400),
        "set a 10-minute timer" to L.Timer(600),
        "set 10 minutes" to L.Timer(600),
        "set alarm for half past 7" to L.Alarm(7, 30),
        "alarm at quarter past seven" to L.Alarm(7, 15),
        "alarm at quarter to 7" to L.Alarm(6, 45),
        "alarm 7 30 pm" to L.Alarm(19, 30),
        "alarm at 7 o'clock pm" to L.Alarm(19, 0),
        "phone mom" to L.Dial(null, "mom"),
        "phone 98765 43210" to L.Dial("9876543210", null),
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
        "५ मिनट का टाइमर" to L.Timer(300),
        "मेरे फ़ोन की टॉर्च जला दो" to L.Torch(true),
        "टॉर्च ऑफ करो" to L.Torch(false),
        "आवाज़ बंद करो" to L.Volume(0, 0),
        "volume 10 badhao" to L.Volume(null, 10),
        "volume 40 tak badhao" to L.Volume(40, 0),
        "awaaz band karo" to L.Volume(0, 0),
        "saade 3 ghante ka timer" to L.Timer(12_600),
        "dedh ghante ka timer" to L.Timer(5400),
        "saade saat baje alarm" to L.Alarm(7, 30),
        "play store kholo" to L.OpenApp("play store"),
        "google maps kholo" to L.OpenApp("google maps"),
        "phone pe kholo" to L.OpenApp("phone pe"),
        "lofi beats bajao" to L.Play("lofi beats"),
    )

    /** Sentences that mention a switch but are not asking for it. */
    @Test fun leftForTheModel() {
        for (s in listOf(
            "tell me a joke", "", "what is a torch", "how do I save battery on my phone", "why is my phone volume so low",
            "how to set an alarm", "aaj ka mausam kaisa hai", "cancel the 7 am alarm", "7 baje ka alarm band karo",
            "open youtube and search cats", "flash sale kab hai", "explain what a timer does",
            "what is the volume of a sphere with radius 10", "remind me to buy a torch", "buy a torch on the way",
            "set a meeting in 30 minutes with Raj", "remind me when the timer has 5 minutes left", "volume karo", "torch band mat karo",
            // only a part is understood: a wrong time is worse than none
            "timer for two hundred and five minutes", "timer 1 hour 30", "alarm at 10 past 7", "alarm at ten past 7", "alarm at 0730",
            "phone silent karo", "phone ko silent karo",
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
        assertEquals("0.", calc("0.3 - 0.2 - 0.1"))
        assertEquals("0.", calc("1/3 + 1/3 + 1/3 - 1"))
        assertEquals("0.3333333333.", calc("1 / 3"))
        assertEquals("0.00000001.", calc("0.0001 * 0.0001"))
        assertEquals("1000000000000.", calc("1000000 * 1000000"))
        assertEquals("84.", calc("१२ x ७"))
        assertNull(calc("call 98765 43210"))
        assertNull(calc("42"))
        assertNull(calc("2 +"))
    }

    @Test fun theAppThatIsMeant() {
        val apps = listOf("Phone", "PhonePe", "Contacts", "Maps", "GPay", "Paytm", "Play Store", "WhatsApp Business", "WhatsApp")
        for ((name, want) in listOf("phone pe" to "PhonePe", "phone" to "Phone", "whatsapp" to "WhatsApp", "google maps" to "Maps", "google pay" to "GPay", "play store" to "Play Store")) {
            assertEquals(name, want, Intents.bestApp(apps, name)?.let { apps[it] })
        }
        for (none in listOf("", " ", "chess", "google", "google chess")) assertNull(none, Intents.bestApp(apps, none))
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
