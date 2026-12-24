package app.kratos.mobile.brain

import java.text.Normalizer

/** Digits of any script as 0-9: a pattern may accept "५" where turning it into a number fails. */
internal fun asciiDigits(s: String): String =
    if (s.all { it < '\u0080' }) s else s.map { if (it.isDigit()) '0' + Character.digit(it, 10) else it }.joinToString("")

/** One spelling for letters that can be written in two ways, such as "फ़". */
private fun nfc(s: String): String = Normalizer.normalize(s, Normalizer.Form.NFC)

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
    ).map { nfc(it.first) to it.second }.sortedByDescending { it.first.length }

    private val lead = Regex("^(?:(?:hey|hi|hello|ok|okay|please|kratos|zara|jara|mujhe|ek baar|can you|could you|will you)\\b[ ,]*)+")
    private val please = Regex("(?:\\s+(?:please|plz|pls))+$")
    private fun vocabulary(vararg lines: String): Set<String> = lines.flatMap { nfc(it).split(' ') }.toSet()

    /** What surrounds a switch in a sentence that asks for nothing else. */
    private val around = vocabulary("the my it now abhi zara ki ka ke ko phone phone's mobile meri mera mere फ़ोन फोन मोबाइल मेरी मेरा मेरे कृपया")
    private val plain = around + vocabulary("turn switch set put make to all way a karo kar do kardo de dena kijiye dijiye rakho na दो दे")
    private val offWords = vocabulary("off band bandh bujha bujhao disable stop close khatam ऑफ ऑफ़ बुझा बुझाओ")
    private val torchWords = plain + offWords + vocabulary(
        "torch torchlight tourch flash light flashlight on chalu chalao chala jalao jala enable start open kholo khol lagao laga activate ऑन जला",
    )
    private val upWords = vocabulary("up unmute badhao badha badhado increase raise zyada jyada louder tez high higher बढ़ा ज़्यादा")
    private val downWords = vocabulary("down kam ghatao ghata decrease reduce lower dhima dheema dheere quiet quieter low softer घटाओ घटा धीमी")
    private val muteWords = vocabulary("mute zero silent off band bandh ऑफ ऑफ़")
    private val maxWords = vocabulary("max maximum full")
    private val volumeAsk = around + vocabulary("volume awaaz awaz awaj level current media music what what's is kitna kitni hai he h kya check show tell me batao")
    private val volumeWords = plain + volumeAsk + upWords + downWords + muteWords + maxWords +
        vocabulary("sound change adjust at by percent tak pe par se bit little thoda thodi sa si more aur तक पर थोड़ा थोड़ी और")
    private val lengthWords = plain + vocabulary("start laga lagao an and aur for of me")
    private val levelAfter = vocabulary("tak pe par तक पर")
    /** Sentences about something else that happens to have a timer in it. */
    private val otherBusiness = Regex("\\b(remind|reminder|buy|meeting|yaad|kharid\\w*)\\b")
    private val opens = Regex("\\s(?:kholo|khol do|kholdo|khol|open karo|open kar do|open kar)$")
    private val cancelWords = Regex("\\b(cancel|delete|remove|hatao|hata do|band|off|stop|mat)\\b")
    private const val UNIT = "(?:hours?|hrs?|ghante|ghanta|minutes?|minat|mins?|seconds?|secs?|sekand)"
    private val durationUnit = Regex("(\\d+(?:\\.\\d+)?)[\\s-]*($UNIT)\\b")
    private val question = Regex(
        "^(?:who|why|how|explain|which|should|would|is|are|was|does|when|where|write|tell me (?:about|a|an|why|how)|" +
            "what(?:'s| is| are)? (?:a|an)\\b|what (?:is|are) the (?:best|difference)|what should|what happens|can i|can a)\\b" +
            "|\\b(?:kyu|kyun|kyon|kaise|kaisa|matlab|meaning|kya hota hai)\\b",
    )
    private val numberWords = mapOf(
        "one" to 1, "ek" to 1, "a" to 1, "an" to 1, "two" to 2, "do" to 2, "three" to 3, "teen" to 3, "four" to 4, "char" to 4, "chaar" to 4,
        "five" to 5, "paanch" to 5, "panch" to 5, "six" to 6, "chhe" to 6, "seven" to 7, "saat" to 7, "eight" to 8, "aath" to 8,
        "nine" to 9, "nau" to 9, "ten" to 10, "das" to 10, "fifteen" to 15, "pandrah" to 15, "twenty" to 20, "bees" to 20,
        "thirty" to 30, "tees" to 30, "forty" to 40, "chalis" to 40, "fifty" to 50, "sixty" to 60, "seventy" to 70, "eighty" to 80, "ninety" to 90,
        "eleven" to 11, "gyarah" to 11, "twelve" to 12, "barah" to 12, "thirteen" to 13, "fourteen" to 14, "sixteen" to 16, "seventeen" to 17,
        "eighteen" to 18, "nineteen" to 19,
    )
    private val tensAndOnes = Regex("\\b(twenty|thirty|forty|fifty|sixty|seventy|eighty|ninety)[\\s-]+(one|two|three|four|five|six|seven|eight|nine)\\b")
    private val wordBeforeUnit = Regex("\\b(${numberWords.keys.joinToString("|")})(?=(?:\\s+and\\s+(?:a\\s+)?half)?[\\s-]+$UNIT\\b)")
    private val halfOfOne = Regex("\\bhalf an? (hour|minute)\\b")
    private val bareHalf = Regex("\\b(?:half|aadha|aadhe|adha|adhe)[\\s-]+(hour|ghanta|ghante|minute|minat)\\b")
    private val oddQuarters = Regex("\\b(saade|sade|saadhe|sava|paune)\\s+(\\d{1,2})(?=[\\s-]+$UNIT\\b)")
    private val oneOrTwoAndAHalf = Regex("\\b(dedh|dhai|adhai|dhaai)(?=\\s+$UNIT\\b)")
    private val halfThenUnit = Regex("\\b(\\d+) and (?:a )?half(?=[\\s-]+$UNIT\\b)")
    private val unitThenHalf = Regex("\\b(\\d+)[\\s-]*($UNIT) (?:and |aur )?(?:a )?half\\b(?! (?:an? )?$UNIT\\b)")
    /** Part of an amount that no rule took: what is left of the sentence would name a wrong one. */
    private val unread = Regex(
        "\\d|\\b(?:half|quarters?|aadha|aadhe|adha|adhe|saade|sade|saadhe|sava|paune|dedh|dhai|hundred|thousand|point|" +
            (numberWords.keys - setOf("a", "an", "one", "ek", "do")).joinToString("|") + ")\\b",
    )
    private val quarterHour = Regex("\\b(half past|quarter past|quarter after|quarter to|quarter till|saade|sade|saadhe|sava|paune)\\s+(\\d{1,2}|[a-z]+)\\b")
    private val clock = Regex("(?<!\\d)(\\d{1,2})(?!\\d)(?:[:. ](\\d{2})(?!\\d))?\\s*(am|pm|a\\.m|p\\.m|a m|p m)?\\b")

    fun normalize(raw: String): String {
        var t = asciiDigits(nfc(raw)).trim()
        for ((from, to) in devanagari) t = t.replace(from, " $to ")
        t = t.lowercase().replace('’', '\'')
            .replace(Regex("[\\p{Punct}&&[^:+./@'\\-]]"), " ").replace(Regex("\\s+"), " ").trim().trimEnd('.', '-', ' ')
        return please.replace(lead.replace(t, "").trim(), "")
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
                return torch(t)
            }
            if (Regex("\\b(volume|awaaz|awaz|awaj)\\b|\\bsound (?:up|down|badhao|kam)\\b|^(?:mute|unmute)(?: (?:the )?phone)?$").containsMatchIn(t)) {
                return volume(t)
            }
            if (Regex("\\balarm\\b|\\bwake me\\b|\\bjaga(o| do| dena)\\b").containsMatchIn(t)) return alarm(t)
            if (Regex("\\b(timer|countdown)\\b").containsMatchIn(t)) return if (otherBusiness.containsMatchIn(t)) null else timer(t)
            // without the word "timer" the length has to be all there is: "set a meeting in 30 minutes" is something else
            if (Regex("^(?:set|start|laga|lagao)\\b.*$UNIT\\b").containsMatchIn(t)) {
                val rest = durationUnit.replace(spelledOut(t), " ").trim().split(Regex("\\s+"))
                return if (rest.all { it in lengthWords }) timer(t) else null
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
        // "play store kholo", "google maps kholo": the verb is at the end, the first word is part of a name
        if (opens.containsMatchIn(t)) return null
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

    /** Every word has to be one that belongs to the switch: "buy a torch on the way" is not about this one. */
    private fun torch(t: String): LocalAction? {
        val w = t.split(' ')
        return if (w.all { it in torchWords }) LocalAction.Torch(w.none { it in offWords }) else null
    }

    private fun volume(t: String): LocalAction? {
        val w = t.split(' ')
        val at = w.indexOfFirst { it.matches(Regex("\\d{1,3}")) }
        if (w.filterIndexed { i, it -> i != at && it !in volumeWords }.isNotEmpty()) return null
        val up = w.any { it in upWords }
        val down = w.any { it in downWords }
        val mute = w.any { it in muteWords }
        if (up && down) return null
        if (at >= 0) {
            if (mute) return null
            val n = w[at].toInt().coerceIn(0, 100)
            // "up to 40" and "40 tak" name the level; "up by 10" and "10 badhao" name the step
            val level = w.getOrNull(at - 1) in setOf("to", "at") || w.drop(at + 1).firstOrNull { it != "percent" } in levelAfter
            return if ((up || down) && !level) LocalAction.Volume(null, if (up) n else -n) else LocalAction.Volume(n, 0)
        }
        return when {
            mute -> LocalAction.Volume(0, 0)
            w.any { it in maxWords } -> LocalAction.Volume(100, 0)
            up -> LocalAction.Volume(null, 15)
            down -> LocalAction.Volume(null, -15)
            w.all { it in volumeAsk } -> LocalAction.Volume(null, 0)
            else -> null
        }
    }

    /** Amounts in one form, a number and its unit: "an hour and a half" is "1.5 hour". */
    private fun spelledOut(t: String): String {
        fun half(unit: String) = if (unit.startsWith("min")) "30 second" else "30 minute"
        var s = tensAndOnes.replace(t) { "${numberWords.getValue(it.groupValues[1]) + numberWords.getValue(it.groupValues[2])}" }
        s = halfOfOne.replace(s) { half(it.groupValues[1]) }
        s = wordBeforeUnit.replace(s) { "${numberWords.getValue(it.groupValues[1])}" }
        s = oddQuarters.replace(s) {
            "${it.groupValues[2].toInt() + when (it.groupValues[1]) { "sava" -> 0.25; "paune" -> -0.25; else -> 0.5 }}"
        }
        s = oneOrTwoAndAHalf.replace(s) { if (it.value == "dedh") "1.5" else "2.5" }
        s = halfThenUnit.replace(s) { "${it.groupValues[1]}.5" }
        s = unitThenHalf.replace(s) { "${it.groupValues[1]}.5 ${it.groupValues[2]}" }
        return bareHalf.replace(s) { half(it.groupValues[1]) }
    }

    /** The length named in [t]: 0 when it names none, null when only a part of it is understood. */
    private fun seconds(t: String): Int? {
        val s = spelledOut(t)
        if (!durationUnit.containsMatchIn(s)) return 0
        if (unread.containsMatchIn(durationUnit.replace(s, " "))) return null
        var secs = 0.0
        for (m in durationUnit.findAll(s)) {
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
        val s = seconds(t) ?: return null
        return if (s < 1) null else LocalAction.Timer(s)
    }

    private fun alarm(t: String): LocalAction? {
        if (cancelWords.containsMatchIn(t)) return null
        // "wake me in 20 minutes" is a countdown, not a clock time
        val inTime = seconds(t) ?: return null
        if (inTime > 0) return LocalAction.Timer(inTime)
        val spoken = quarterHour.replace(t) {
            val h = it.groupValues[2].let { w -> w.toIntOrNull() ?: numberWords[w] }
            val time = when (it.groupValues[1]) {
                "half past", "saade", "sade", "saadhe" -> h?.let { "$h:30" }
                "quarter past", "quarter after", "sava" -> h?.let { "$h:15" }
                else -> h?.let { "${if (h in 1..12) (h + 10) % 12 + 1 else (h + 23) % 24}:45" }
            }
            time ?: it.value
        }
        val m = clock.find(spoken) ?: return null
        val rest = spoken.removeRange(m.range)
        if (unread.containsMatchIn(rest)) return null
        var h = m.groupValues[1].toInt()
        val min = m.groupValues[2].ifEmpty { "0" }.toInt()
        val mer = m.groupValues[3].replace(" ", "").replace(".", "").ifEmpty { Regex("\\b(?:am|pm)\\b").find(rest)?.value.orEmpty() }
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

    /** "phone mom" is a call; "phone silent karo" and "phone pe kholo" (PhonePe) are about something else. */
    private fun phoned(t: String): String? {
        val who = Regex("^phone\\s+(?!(?:karo|lagao|kar do|number|ki|ka|ke|ko|pe|par|me|mein|se|is|silent)\\b)(.+)$").find(t)?.groupValues?.get(1) ?: return null
        val hinglish = opens.containsMatchIn(t) || Regex("\\s(?:karo|kar do|kardo)$").containsMatchIn(t)
        return if (hinglish && who.none { it.isDigit() }) null else who
    }

    private fun call(t: String): LocalAction? {
        val who = Regex("^(?:call|dial)\\s+(?!karo\\b|lagao\\b|kar do\\b|number\\b|ki\\b|ka\\b|ke\\b)(.+)$").find(t)?.groupValues?.get(1)
            ?: phoned(t)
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

    /** Which of the app names on this phone is meant, or null. */
    fun bestApp(labels: List<String>, name: String): Int? {
        val want = name.lowercase().replace(" ", "")
        if (want.isEmpty()) return null
        val flat = labels.map { it.lowercase().replace(" ", "") }
        flat.indices.filter { want in flat[it] }.minByOrNull { if (flat[it] == want) 0 else if (flat[it].startsWith(want)) 1 else 2 }?.let { return it }
        // Google leaves its name out of its own: "Maps", "GPay"
        val short = want.removePrefix("google")
        if (short == want || short.isEmpty()) return null
        return flat.indexOfFirst { it == short || it == "g$short" }.takeIf { it >= 0 }
    }

    /** Digits and a leading plus only: * and # make dialer codes, which can act on the phone by themselves. */
    fun dialable(number: String?): String = asciiDigits(number.orEmpty()).filter { it in '0'..'9' || it == '+' }

    /** Only http(s), tel, mailto and geo may ever be opened. */
    fun safeUrl(url: String): Boolean {
        val u = url.trim().lowercase()
        return Regex("^(https?://|tel:|mailto:|geo:)\\S+$").matches(u)
    }
}
