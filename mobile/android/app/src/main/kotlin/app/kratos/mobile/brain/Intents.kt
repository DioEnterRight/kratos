package app.kratos.mobile.brain

/** Local, offline intent table (English + Hinglish). Pure: text in, action data out. */
sealed interface LocalAction {
    data class OpenApp(val name: String) : LocalAction
    data class Dial(val number: String?, val who: String?) : LocalAction
    data class Timer(val seconds: Int, val label: String = "") : LocalAction
    data class Alarm(val hour: Int, val minute: Int, val label: String = "") : LocalAction
    data class Torch(val on: Boolean) : LocalAction
    data class Volume(val level: Int?, val delta: Int) : LocalAction
    data object Battery : LocalAction
    data object Time : LocalAction
    data object Date : LocalAction
    data class OpenUrl(val url: String) : LocalAction
    data class Search(val query: String) : LocalAction
    data class Settings(val page: String) : LocalAction
}

object Intents {
    private val devanagari = listOf(
        "खोलो" to "kholo", "खोल दो" to "kholo", "कॉल" to "call", "कॉल करो" to "call karo", "टाइमर" to "timer",
        "टॉर्च" to "torch", "बैटरी" to "battery", "अलार्म" to "alarm", "बंद" to "band", "चालू" to "chalu",
        "वॉल्यूम" to "volume", "सेटिंग" to "settings", "मिनट" to "minute", "सेकंड" to "second", "घंटा" to "hour",
        "क्रोम" to "chrome", "यूट्यूब" to "youtube", "व्हाट्सएप" to "whatsapp", "कैमरा" to "camera",
    )
    private val lead = Regex("^(?:(?:hey|hi|hello|ok|okay|please|kratos|zara|jara|mujhe|ek|can you|could you|will you)[ ,]+)+")
    private val offWords = Regex("\\b(off|band|bujha|bujhao|bujha do|disable|stop|close|khatam)\\b")
    private val durationUnit = Regex("(\\d+(?:\\.\\d+)?)\\s*(hours?|hrs?|hr|ghante|ghanta|minutes?|mins?|min|seconds?|secs?|sec|sekand|second)\\b")

    fun normalize(raw: String): String {
        var t = raw.trim()
        for ((from, to) in devanagari) t = t.replace(from, " $to ")
        t = t.lowercase().replace(Regex("[\\p{Punct}&&[^:+./@'\\-]]"), " ").replace(Regex("\\s+"), " ").trim().trimEnd('.', '-', ' ')
        return lead.replace(t, "").trim()
    }

    fun parse(raw: String): LocalAction? {
        val t = normalize(raw)
        if (t.isEmpty()) return null

        // settings
        if (Regex("\\bsettings?\\b").containsMatchIn(t)) return Settings(settingsPage(t))

        // torch
        if (Regex("\\b(torch|torchlight|tourch|flash ?light|flash)\\b").containsMatchIn(t))
            return LocalAction.Torch(!offWords.containsMatchIn(t))

        // battery
        if (Regex("\\bbattery\\b").containsMatchIn(t) && !t.contains("saver")) return LocalAction.Battery

        // volume
        if (Regex("\\b(volume|awaaz|awaz|awaj)\\b").containsMatchIn(t)) return volume(t)

        // alarm
        if (Regex("\\balarm\\b|\\bwake me\\b|\\bjaga(o|na)\\b").containsMatchIn(t)) return alarm(t)

        // timer
        if (Regex("\\btimer\\b|\\bcountdown\\b").containsMatchIn(t) ||
            Regex("^(?:set|start|laga|lagao)\\b.*\\d+\\s*(?:hours?|hrs?|min|mins|minutes?|sec|secs|seconds?|ghante|ghanta)\\b").containsMatchIn(t)
        ) return timer(t)

        // call
        call(t)?.let { return it }

        // search
        Regex("^(?:search|google|look up|lookup|find)\\s+(?:for\\s+)?(.+)$").find(t)?.let { return LocalAction.Search(it.groupValues[1]) }
        Regex("^(.+?)\\s+(?:search karo|search kar do|search kar|google karo|dhundo|dhoondo|khojo|dhundho)$").find(t)?.let { return LocalAction.Search(it.groupValues[1]) }

        // open
        val open = Regex("^(?:open|launch|start|run)\\s+(.+)$").find(t)?.groupValues?.get(1)
            ?: Regex("^(.+?)\\s+(?:kholo|khol do|kholdo|khol|open karo|open kar do|open kar|chalu karo|chalao|chala do|start karo|launch karo)$").find(t)?.groupValues?.get(1)
        if (open != null) return openTarget(open)

        // time / date
        if (Regex("^(?:what(?:'s| is)? (?:the )?(?:current )?time|what time is it(?: now)?|current time|time(?: kya(?: hai)?)?|kitne baje(?: hain?)?|samay kya(?: hai)?|waqt kya(?: hai)?|time batao|tell me the time)$").matches(t))
            return LocalAction.Time
        if (Regex("^(?:what(?:'s| is)? (?:the )?(?:date|day)(?: today)?|today'?s date|date(?: kya(?: hai)?)?|aaj (?:kya|ki|ka)\\b.*|aaj ki tareekh.*|tareekh.*|tarikh.*|what day is it|date batao)$").matches(t))
            return LocalAction.Date
        return null
    }

    private fun settingsPage(t: String): String = when {
        Regex("wi-?fi").containsMatchIn(t) -> "wifi"
        t.contains("bluetooth") -> "bluetooth"
        Regex("display|brightness").containsMatchIn(t) -> "display"
        Regex("\\bsound\\b|volume").containsMatchIn(t) -> "sound"
        t.contains("location") -> "location"
        t.contains("battery") -> "battery"
        Regex("\\bapps?\\b").containsMatchIn(t) -> "apps"
        t.contains("notification") -> "notifications"
        else -> "general"
    }

    private fun volume(t: String): LocalAction {
        Regex("(\\d{1,3})").find(t)?.let { return LocalAction.Volume(it.groupValues[1].toInt().coerceIn(0, 100), 0) }
        return when {
            Regex("\\b(mute|zero|silent)\\b").containsMatchIn(t) -> LocalAction.Volume(0, 0)
            Regex("\\b(max|maximum|full)\\b").containsMatchIn(t) -> LocalAction.Volume(100, 0)
            Regex("\\b(up|badhao|badha|increase|zyada|louder|tez|high)\\b").containsMatchIn(t) -> LocalAction.Volume(null, 15)
            Regex("\\b(down|kam|ghatao|ghata|decrease|lower|dhima|quiet|low)\\b").containsMatchIn(t) -> LocalAction.Volume(null, -15)
            else -> LocalAction.Volume(null, 0)
        }
    }

    private fun timer(t: String): LocalAction? {
        var secs = 0.0
        for (m in durationUnit.findAll(t)) {
            val n = m.groupValues[1].toDouble()
            secs += when (m.groupValues[2].first()) {
                'h', 'g' -> n * 3600
                'm' -> n * 60
                else -> n
            }
        }
        if (secs < 1.0) return null
        return LocalAction.Timer(secs.toInt().coerceAtMost(24 * 3600))
    }

    private fun alarm(t: String): LocalAction? {
        val m = Regex("(\\d{1,2})(?:[:.](\\d{2}))?\\s*(am|pm|a m|p m|baje|bje)?").find(t) ?: return null
        var h = m.groupValues[1].toInt()
        val min = m.groupValues[2].ifEmpty { "0" }.toInt()
        val mer = m.groupValues[3].replace(" ", "")
        val pmWord = Regex("\\b(shaam|sham|evening|raat|night|dopahar|afternoon)\\b").containsMatchIn(t)
        val amWord = Regex("\\b(subah|morning|savere|sawere)\\b").containsMatchIn(t)
        if (mer == "pm" || (mer != "am" && pmWord)) { if (h < 12) h += 12 }
        else if (mer == "am" || amWord) { if (h == 12) h = 0 }
        if (h !in 0..23 || min !in 0..59) return null
        return LocalAction.Alarm(h, min)
    }

    private fun call(t: String): LocalAction? {
        val who = Regex("^(?:call|dial|phone)\\s+(?!karo|lagao|kar do)(.+)$").find(t)?.groupValues?.get(1)
            ?: Regex("^(.+?)\\s+ko\\s+(?:call|phone|dial|fone)\\b.*$").find(t)?.groupValues?.get(1)
        if (who == null) {
            return if (Regex("^(?:call|dial|phone)(?: karo| lagao| kar do)?$").matches(t)) LocalAction.Dial(null, null) else null
        }
        val w = who.replace(Regex("\\s+(?:karo|kar do|lagao|please)$"), "").trim()
        val digits = w.replace(Regex("[\\s\\-()]"), "")
        return if (Regex("^\\+?\\d{3,15}$").matches(digits)) LocalAction.Dial(digits, null) else LocalAction.Dial(null, w)
    }

    private fun openTarget(raw: String): LocalAction {
        val target = raw.removePrefix("the ").removePrefix("my ").trim()
        if (Regex("^https?://\\S+$").matches(target)) return LocalAction.OpenUrl(target)
        if (Regex("^(?:www\\.)?[a-z0-9][a-z0-9\\-]*(?:\\.[a-z0-9\\-]+)*\\.[a-z]{2,}(?:/\\S*)?$").matches(target))
            return LocalAction.OpenUrl("https://$target")
        val site = Regex("^(.+?)\\s+(?:website|site|web)$").find(target)?.groupValues?.get(1)
        if (site != null) return LocalAction.Search(site)
        return LocalAction.OpenApp(target.removeSuffix(" app").removeSuffix(" application").trim())
    }

    /** Only http(s), tel, mailto and geo may ever be opened. */
    fun safeUrl(url: String): Boolean {
        val u = url.trim().lowercase()
        return Regex("^(https?://|tel:|mailto:|geo:)\\S+$").matches(u)
    }
}
