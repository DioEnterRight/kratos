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
    data object Help : LocalAction
    data class Calc(val expression: String, val result: String) : LocalAction
    data class OpenUrl(val url: String) : LocalAction
    data class Search(val query: String) : LocalAction
    data class Navigate(val place: String) : LocalAction
    data class Play(val query: String) : LocalAction
    data class Settings(val page: String) : LocalAction
}

/**
 * Deliberately narrow: a sentence this table does not clearly understand returns null, so it reaches
 * the model or the PC instead of flipping a switch by mistake.
 */
object Intents {
    // longest first, so "कॉल करो" wins over "कॉल"
    private val devanagari = listOf(
        "खोलो" to "kholo", "खोल दो" to "kholo", "खोलें" to "kholo", "कॉल करो" to "call karo", "कॉल" to "call", "फोन करो" to "call karo",
        "टाइमर" to "timer", "टॉर्च" to "torch", "टार्च" to "torch", "बैटरी" to "battery", "अलार्म" to "alarm",
        "बंद" to "band", "चालू" to "chalu", "जलाओ" to "chalu", "करो" to "karo", "कर दो" to "kar do", "लगाओ" to "lagao", "लगा दो" to "laga do",
        "वॉल्यूम" to "volume", "आवाज़" to "awaaz", "आवाज" to "awaaz", "बढ़ाओ" to "badhao", "कम" to "kam",
        "सेटिंग्स" to "settings", "सेटिंग" to "settings", "मिनट" to "minute", "सेकंड" to "second", "घंटा" to "hour", "घंटे" to "ghante",
        "क्रोम" to "chrome", "यूट्यूब" to "youtube", "व्हाट्सएप" to "whatsapp", "कैमरा" to "camera",
        "कितने बजे" to "kitne baje", "बजे" to "baje", "कितनी" to "kitni", "समय क्या" to "samay kya", "तारीख" to "tareekh",
        "सुबह" to "subah", "शाम" to "shaam", "रात" to "raat", "को" to "ko", "का" to "ka", "की" to "ki", "है" to "hai", "आज" to "aaj",
    ).sortedByDescending { it.first.length }

    private val lead = Regex("^(?:(?:hey|hi|hello|ok|okay|please|kratos|zara|jara|mujhe|ek baar|can you|could you|will you)\\b[ ,]*)+")
    private val offWords = Regex("\\b(off|band|bandh|bujha|bujhao|bujha do|disable|stop|close|khatam)\\b")
    private val cancelWords = Regex("\\b(cancel|delete|remove|hatao|hata do|band|off|stop|mat)\\b")
    private val durationUnit =
        Regex("(\\d+(?:\\.\\d+)?)\\s*(hours?|hrs?|ghante|ghanta|minutes?|minat|mins?|seconds?|secs?|sekand)\\b")
    private val question = Regex(
        "^(?:who|why|how|explain|which|should|would|is|are|was|does|when|where|write|tell me (?:about|a|an|why|how)|" +
            "what(?:'s| is| are)? (?:a|an)\\b|what (?:is|are) the (?:best|difference)|what should|what happens|can i|can a)\\b" +
            "|\\b(?:kyu|kyun|kyon|kaise|kaisa|matlab|meaning|kya hota hai)\\b",
    )
    private val numberWords = mapOf(
        "one" to 1, "ek" to 1, "a" to 1, "an" to 1, "two" to 2, "do" to 2, "three" to 3, "teen" to 3, "four" to 4, "char" to 4, "chaar" to 4,
        "five" to 5, "paanch" to 5, "panch" to 5, "six" to 6, "chhe" to 6, "seven" to 7, "saat" to 7, "eight" to 8, "aath" to 8,
        "nine" to 9, "nau" to 9, "ten" to 10, "das" to 10, "fifteen" to 15, "pandrah" to 15, "twenty" to 20, "bees" to 20,
        "thirty" to 30, "tees" to 30, "forty" to 40, "chalis" to 40,
    )
    private val wordBeforeUnit = Regex("\\b(${numberWords.keys.joinToString("|")})\\s+(?=(?:hours?|ghante|ghanta|minutes?|minat|mins?|seconds?|sekand)\\b)")

    fun normalize(raw: String): String {
        var t = raw.trim()
        for ((from, to) in devanagari) t = t.replace(from, " $to ")
        t = t.lowercase().replace('’', '\'')
            .replace(Regex("[\\p{Punct}&&[^:+./@'\\-]]"), " ").replace(Regex("\\s+"), " ").trim().trimEnd('.', '-', ' ')
        return lead.replace(t, "").trim()
    }

    fun parse(raw: String): LocalAction? {
        if (raw.length > 300) return null // long prompts are for the model, not a switch table
        url(raw)?.let { return it }
        Calculator.parse(lead.replace(raw.lowercase().trim(), ""))?.let { return it }
        val t = normalize(raw)
        if (t.isEmpty()) return null
        val words = t.split(' ').size

        if (t.matches(Regex("help|what can you do|what do you do|commands|tum kya kar sakte ho|kya kar sakte ho|madad"))) return LocalAction.Help
        status(t)?.let { return it }
        if (question.containsMatchIn(t)) return null

        explicit(t)?.let { return it }

        if (Regex("\\bsettings?\\b").containsMatchIn(t) && words <= 5) return LocalAction.Settings(settingsPage(t))

        if (words <= 12) {
            if (Regex("\\b(torch|torchlight|tourch|flash ?light)\\b|\\bflash (?:on|off|chalu|band|jalao)\\b|\\b(?:on|off) (?:the )?flash\\b").containsMatchIn(t)) {
                return LocalAction.Torch(!offWords.containsMatchIn(t))
            }
            if (Regex("\\b(volume|awaaz|awaz|awaj)\\b|\\bsound (?:up|down|badhao|kam)\\b|^(?:mute|unmute)(?: (?:the )?phone)?$").containsMatchIn(t)) {
                return volume(t)
            }
            if (Regex("\\balarm\\b|\\bwake me\\b|\\bjaga(o| do| dena)\\b").containsMatchIn(t)) return alarm(t)
            if (Regex("\\b(timer|countdown)\\b").containsMatchIn(t) ||
                Regex("^(?:set|start|laga|lagao)\\b.*(?:hours?|mins?|minutes?|secs?|seconds?|ghante|ghanta)\\b").containsMatchIn(t)
            ) {
                return timer(t)
            }
        }

        call(t)?.let { return it }

        val open = Regex("^(?:open|launch|start|run)\\s+(.+)$").find(t)?.groupValues?.get(1)
            ?: Regex("^(.+?)\\s+(?:kholo|khol do|kholdo|khol|open karo|open kar do|open kar|chalu karo|chalao|chala do|start karo|launch karo)$")
                .find(t)?.groupValues?.get(1)
        if (open != null) return openTarget(open)
        return null
    }

    /** A link keeps its case and punctuation, so it is read before the text is normalised. */
    private fun url(raw: String): LocalAction? {
        val t = raw.trim()
        val m = Regex("^(?:(?:open|launch)\\s+)?(https?://\\S+?)(?:\\s+(?:kholo|khol do|open karo))?$", RegexOption.IGNORE_CASE).find(t)
        return m?.let { LocalAction.OpenUrl(it.groupValues[1]) }
    }

    /** Whole-sentence status questions only: "how do I save battery" is for the model. */
    private fun status(t: String): LocalAction? {
        val battery = "(?:(?:what'?s|what is|how much is|how'?s|check|show|tell me|get)\\s+)?" +
            "(?:(?:my|the|phone|mobile|meri|mera)\\s+(?:(?:ki|ka)\\s+)?)*battery" +
            "(?:\\s+(?:level|status|percentage|percent|left|kitni(?:\\s+(?:hai|he|h|bachi(?:\\s+hai)?))?|" +
            "kitna(?:\\s+(?:hai|percent(?:\\s+hai)?))?|kya hai|check(?:\\s+karo)?|batao|dikhao))?"
        if (Regex(battery).matches(t) || Regex("how much battery(?:\\s+(?:is left|do i have|left))?").matches(t)) return LocalAction.Battery
        if (Regex("(?:what(?:'s| is)? (?:the )?(?:current )?time(?: is it)?(?: now)?|what time is it(?: now)?|current time|time(?: kya(?: hua)?(?: hai)?)?|" +
                "kitne baje(?: hain?)?|samay kya(?: hai)?|waqt kya(?: hai)?|time batao|tell me the time)").matches(t)
        ) return LocalAction.Time
        if (Regex("(?:what(?:'s| is)? (?:the )?(?:date|day)(?: today| is it)?|what day is (?:it|today)|today'?s date|date(?: kya(?: hai)?| batao)?|" +
                "aaj (?:(?:ki|ka|kya) )?(?:date|tareekh|tarikh|din)(?: kya)?(?: hai)?|(?:tareekh|tarikh)(?: kya(?: hai)?| batao)?)").matches(t)
        ) return LocalAction.Date
        return null
    }

    /** Sentences that name their own verb, checked before the keyword switches. */
    private fun explicit(t: String): LocalAction? {
        Regex("^(?:play)\\s+(.+?)(?:\\s+on youtube)?$").find(t)?.let { return LocalAction.Play(it.groupValues[1]) }
        Regex("^(?:youtube (?:pe|par) )?(.+?)\\s+(?:youtube (?:pe|par) )?(?:bajao|baja do|play karo|play kar do)$").find(t)?.let {
            return LocalAction.Play(it.groupValues[1])
        }
        Regex("^(?:navigate|directions?|route|take me)\\s+(?:to\\s+)?(.+)$").find(t)?.let { return LocalAction.Navigate(it.groupValues[1]) }
        Regex("^(.+?)\\s+(?:ka rasta(?: dikhao| batao)?|le chalo)$").find(t)?.let { return LocalAction.Navigate(it.groupValues[1]) }
        Regex("^(?:search|google|look up|lookup)\\s+(?:for\\s+)?(.+)$").find(t)?.let { return LocalAction.Search(it.groupValues[1]) }
        Regex("^(.+?)\\s+(?:search karo|search kar do|search kar|google karo|dhundo|dhoondo|khojo|dhundho)$").find(t)?.let {
            return LocalAction.Search(it.groupValues[1])
        }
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
        else -> "general"
    }

    private fun volume(t: String): LocalAction {
        Regex("(\\d{1,3})").find(t)?.let { return LocalAction.Volume(it.groupValues[1].toInt().coerceIn(0, 100), 0) }
        return when {
            Regex("\\b(mute|zero|silent)\\b").containsMatchIn(t) -> LocalAction.Volume(0, 0)
            Regex("\\b(max|maximum|full)\\b").containsMatchIn(t) -> LocalAction.Volume(100, 0)
            Regex("\\b(up|unmute|badhao|badha|increase|zyada|louder|tez|high)\\b").containsMatchIn(t) -> LocalAction.Volume(null, 15)
            Regex("\\b(down|kam|ghatao|ghata|decrease|lower|dhima|quiet|low)\\b").containsMatchIn(t) -> LocalAction.Volume(null, -15)
            else -> LocalAction.Volume(null, 0)
        }
    }

    private fun spelledOut(t: String): String {
        val halves = t.replace(Regex("\\b(?:half an|half|aadha|adha) (?:hour|ghanta|ghante)\\b"), "30 minute")
        return wordBeforeUnit.replace(halves) { "${numberWords.getValue(it.groupValues[1])} " }
    }

    private fun seconds(t: String): Int {
        var secs = 0.0
        for (m in durationUnit.findAll(spelledOut(t))) {
            val n = m.groupValues[1].toDouble()
            secs += when (m.groupValues[2].first()) {
                'h', 'g' -> n * 3600
                'm' -> n * 60
                else -> n
            }
        }
        return secs.coerceAtMost(24.0 * 3600).toInt()
    }

    private fun timer(t: String): LocalAction? {
        if (cancelWords.containsMatchIn(t)) return null
        val s = seconds(t)
        return if (s < 1) null else LocalAction.Timer(s)
    }

    private fun alarm(t: String): LocalAction? {
        if (cancelWords.containsMatchIn(t)) return null
        // "wake me in 20 minutes" is a countdown, not a clock time
        val inTime = seconds(t)
        if (inTime > 0) return LocalAction.Timer(inTime)
        val spoken = t
            .replace(Regex("\\b(?:saade|sade|saadhe) (\\d{1,2})\\b"), "$1:30")
            .replace(Regex("\\bsava (\\d{1,2})\\b"), "$1:15")
            .replace(Regex("\\bpaune (\\d{1,2})\\b")) { "${(it.groupValues[1].toInt() + 10) % 12 + 1}:45" }
        val m = Regex("(\\d{1,2})(?:[:.](\\d{2}))?\\s*(am|pm|a\\.m|p\\.m|a m|p m)?").find(spoken) ?: return null
        var h = m.groupValues[1].toInt()
        val min = m.groupValues[2].ifEmpty { "0" }.toInt()
        val mer = m.groupValues[3].replace(" ", "").replace(".", "")
        val morning = Regex("\\b(subah|morning|savere|sawere)\\b").containsMatchIn(t)
        val evening = Regex("\\b(shaam|sham|evening|dopahar|afternoon)\\b").containsMatchIn(t)
        val night = Regex("\\b(raat|night|tonight)\\b").containsMatchIn(t)
        when {
            mer == "am" -> if (h == 12) h = 0
            mer == "pm" -> if (h < 12) h += 12
            night -> if (h == 12) h = 0 else if (h in 5..11) h += 12 // "raat 2 baje" is after midnight
            evening -> if (h < 12) h += 12
            morning -> if (h == 12) h = 0
        }
        if (h !in 0..23 || min !in 0..59) return null
        return LocalAction.Alarm(h, min)
    }

    private fun call(t: String): LocalAction? {
        val who = Regex("^(?:call|dial|phone)\\s+(?!karo\\b|lagao\\b|kar do\\b|number\\b|ki\\b|ka\\b|ke\\b)(.+)$").find(t)?.groupValues?.get(1)
            ?: Regex("^(.+?)\\s+ko\\s+(?:call|phone|dial|fone)\\b.*$").find(t)?.groupValues?.get(1)
        if (who == null) {
            return if (t.matches(Regex("(?:call|dial)(?: karo| lagao| kar do)?|dialer(?: kholo)?|open dialer"))) LocalAction.Dial(null, null) else null
        }
        val w = who.replace(Regex("\\s+(?:karo|kar do|lagao|please)$"), "").trim()
        val digits = w.replace(Regex("[\\s\\-()]"), "")
        return if (Regex("\\+?\\d{3,15}").matches(digits)) LocalAction.Dial(digits, null) else LocalAction.Dial(null, w)
    }

    private fun openTarget(raw: String): LocalAction? {
        val target = raw.removePrefix("the ").removePrefix("my ").trim()
        // "open youtube and search cats" is two steps: leave it to the model
        if (Regex("\\s(?:and|aur|then|phir)\\s").containsMatchIn(target)) return null
        if (Regex("(?:www\\.)?[a-z0-9][a-z0-9\\-]*(?:\\.[a-z0-9\\-]+)*\\.[a-z]{2,}(?:/\\S*)?").matches(target)) {
            return LocalAction.OpenUrl("https://$target")
        }
        Regex("^(.+?)\\s+(?:website|site|web)$").find(target)?.let { return LocalAction.Search(it.groupValues[1]) }
        return LocalAction.OpenApp(target.removeSuffix(" app").removeSuffix(" application").trim())
    }

    /** Digits and a leading plus only: * and # make dialer codes, which can act on the phone by themselves. */
    fun dialable(number: String?): String = number.orEmpty().filter { it.isDigit() || it == '+' }

    /** Only http(s), tel, mailto and geo may ever be opened. */
    fun safeUrl(url: String): Boolean {
        val u = url.trim().lowercase()
        return Regex("^(https?://|tel:|mailto:|geo:)\\S+$").matches(u)
    }
}
