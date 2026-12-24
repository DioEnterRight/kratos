import Foundation

enum PhoneAction: Equatable {
    case timer(seconds: Int, label: String)
    case alarm(hour: Int, minute: Int, label: String)
    case torch(Bool)
    case battery
    case brightness(Int)
    case time
    case date
    case calculate(String)
    case openURL(URL)
    case search(String)
    case openApp(String)
    case dial(String)
    case notify(title: String, text: String)
    case say(String)
    case ring(Bool)
    case clipSet(String)
    case clipGet
}

/// Local intents: no key, no network. English + Hinglish.
enum IntentParser {
    static let numberWords: [String: String] = [
        "one": "1", "two": "2", "three": "3", "four": "4", "five": "5", "six": "6", "seven": "7", "eight": "8",
        "nine": "9", "ten": "10", "eleven": "11", "twelve": "12", "thirteen": "13", "fourteen": "14", "fifteen": "15",
        "sixteen": "16", "seventeen": "17", "eighteen": "18", "nineteen": "19", "twenty": "20", "thirty": "30", "forty": "40",
        "fifty": "50", "sixty": "60", "seventy": "70", "eighty": "80", "ninety": "90",
        "ek": "1", "teen": "3", "char": "4", "chaar": "4", "paanch": "5", "panch": "5", "chhe": "6", "saat": "7",
        "aath": "8", "nau": "9", "das": "10", "pandrah": "15", "bees": "20", "tees": "30",
    ]

    /// Hindi speech recognition writes Devanagari; map the command words onto the Hinglish ones.
    static let devanagari: [String: String] = [
        "टॉर्च": "torch", "फ्लैशलाइट": "flashlight", "बैटरी": "battery", "टाइमर": "timer", "अलार्म": "alarm",
        "मिनट": "minute", "घंटा": "ghanta", "घंटे": "ghante", "सेकंड": "second", "सेकेंड": "second",
        "बंद": "band", "चालू": "chalu", "जलाओ": "jalao", "बुझाओ": "bujhao", "बुझा": "bujha", "ऑफ": "off", "ऑफ़": "off", "ऑन": "on",
        "मत": "mat", "हटाओ": "hatao", "रद्द": "cancel", "कैंसिल": "cancel", "रोज": "roz", "रोज़": "roz", "हर": "har",
        "करो": "karo", "खोलो": "kholo", "लगाओ": "lagao",
        "कितने": "kitne", "कितनी": "kitni", "कितना": "kitna", "बजे": "baje", "सुबह": "subah", "शाम": "shaam", "रात": "raat",
        "दोपहर": "dopahar", "समय": "samay", "टाइम": "time", "क्या": "kya", "तारीख": "tarikh", "आज": "aaj", "कॉल": "call",
        "यूट्यूब": "youtube", "व्हाट्सएप": "whatsapp", "व्हाट्सऐप": "whatsapp", "मैप्स": "maps", "सर्च": "search",
        "है": "hai", "हैं": "hain", "की": "ki", "का": "ka", "के": "ke",
        "एक": "1", "तीन": "3", "चार": "4", "पांच": "5", "पाँच": "5", "छह": "6", "सात": "7", "आठ": "8", "नौ": "9",
        "दस": "10", "पंद्रह": "15", "बीस": "20", "तीस": "30", "दो": "do",
    ]

    private static let units: Set<String> = ["minute", "minutes", "min", "ghanta", "ghante", "hour", "hours", "second", "seconds", "baje"]

    static let apps: [String: String] = [
        "youtube": "youtube://", "whatsapp": "whatsapp://", "instagram": "instagram://", "maps": "maps://",
        "apple maps": "maps://", "google maps": "comgooglemaps://", "spotify": "spotify://", "telegram": "tg://",
        "twitter": "twitter://", "x": "twitter://", "facebook": "fb://", "snapchat": "snapchat://",
        "chrome": "googlechrome://", "gmail": "googlegmail://", "settings": "app-settings:", "messages": "sms:",
        "facetime": "facetime:", "music": "music://", "notes": "mobilenotes://", "mail": "mailto:",
        "photos": "photos-redirect://",
    ]

    /// Lowercase, no sentence punctuation, one word per element. Used as said for search queries.
    private static func words(_ raw: String) -> [String] {
        raw.lowercased()
            .replacingOccurrences(of: "[?!,;।]", with: " ", options: .regularExpression)
            .replacingOccurrences(of: "’", with: "'")
            .split(whereSeparator: { $0.isWhitespace })
            .map(String.init)
    }

    private static func asciiDigits(_ word: String) -> String {
        String(String.UnicodeScalarView(word.unicodeScalars.map { s in
            (0x0966...0x096F).contains(s.value) ? Unicode.Scalar(UInt8(s.value - 0x0966 + 48)) : s
        }))
    }

    /// `words` with Hindi mapped to Hinglish and number words turned into digits.
    static func normalize(_ raw: String) -> String {
        var w = words(raw).map { word -> String in
            let latin = devanagari[word] ?? asciiDigits(word)
            return numberWords[latin] ?? latin
        }
        // "do" is "two" only in front of a unit ("do minute"), otherwise it is "give" or "do".
        for i in w.indices.dropLast() where w[i] == "do" && units.contains(w[i + 1]) { w[i] = "2" }
        // A full stop ends the sentence and belongs to no word.
        return w.joined(separator: " ").replacingOccurrences(of: "[. ]+$", with: "", options: .regularExpression)
    }

    private static func has(_ s: String, _ words: [String]) -> Bool { words.contains { s.contains($0) } }

    private static func match(_ s: String, _ pattern: String) -> [String]? {
        guard let re = try? NSRegularExpression(pattern: pattern),
              let m = re.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) else { return nil }
        return (0..<m.numberOfRanges).map { i in
            Range(m.range(at: i), in: s).map { String(s[$0]) } ?? ""
        }
    }

    private static let unit = "(?:hours?|hrs?|ghant[ae]?|minutes?|minat|mins?|seconds?|secs?|sekand)\\b"
    /// Words that take an alarm or a timer away instead of setting one.
    private static let cancels = "\\b(?:cancel|delete|remove|clear|stop|off|disable|band|bandh|hatao|hata|mat|don't|dont)\\b"
    /// An alarm here fires once, at the next such time: it cannot keep a day or a repeat.
    private static let days = "\\b(?:(?:mon|tues|wednes|thurs|fri|satur|sun)days?|every|everyday|daily|weekdays?|weekends?|roz|rozana|har|"
        + "som(?:var|waar|war)|mangal(?:var|waar|war)?|budh(?:var|waar|war)?|guru(?:var|waar|war)|shukra(?:var|waar|war)|shani(?:var|waar|war)|"
        + "ravi(?:var|waar|war)|it(?:var|waar|war)|january|february|march|april|june|july|august|september|october|november|december)\\b"
    /// Greetings and politeness in front of a sentence.
    private static let lead = "^(?:(?:hey|hi|hello|ok|okay|please|kratos|zara|jara|can you|could you|will you|would you)(?: |$))+"
    /// Asked, not ordered: these go to a model or the PC and never flip a switch.
    private static let question = "^(?:who|whose|why|how|what|what's|whats|which|when|where|explain|should|is|are|was|were|does|did|has|have|write|"
        + "can i|can a|do i|do you|tell me (?:about|a|an|why|how|what|when|where|who))\\b"
        + "|\\b(?:kyu|kyun|kyon|kaise|kaisa|kaisi|matlab|meaning|kya hota hai)\\b"

    // Status questions count only as whole sentences: "what time is it in London" is not about this iPhone.
    private static let askTime = "^(?:(?:tell me |do you know |abhi )?(?:what(?:'?s| is)? )?(?:the )?(?:current )?time(?: is it| it is)?"
        + "(?: now| right now| please| kya| hua| ho| gaya| raha| hai| batao| bata| do| abhi)*"
        + "|(?:abhi )?(?:kitne baje|kya time|samay kya|kya samay|samay|waqt kya)(?: hain?| hue| hua| ho| gaya| gaye| raha| rahe| abhi| batao)*)$"
    private static let askDate = "^(?:(?:tell me |do you know )?(?:what(?:'?s| is)? )?(?:the |current |today'?s )*date(?: is it| it is)?"
        + "(?: today| now| please| kya| hai| aaj| batao| bata| do)*"
        + "|(?:tell me |do you know )?(?:what|which) (?:day|date) (?:is it|is today|it is|today is)(?: today| now)?|what(?:'?s| is) (?:the |today'?s )day(?: today)?"
        + "|aaj (?:(?:ki|ka|kya|kaun sa|kaunsa) )*(?:date|tarikh|tareekh|din)(?: kya| hai| batao)*"
        + "|(?:kya )?(?:tarikh|tareekh|kaun sa din|kaunsa din)(?: kya| hai| aaj| batao)*)$"
    private static let askBattery = "^(?:(?:(?:what(?:'?s| is)|how much is|how'?s|how is|check|show me|show|tell me|get) )?"
        + "(?:(?:my|the|phone|phone's|mobile|iphone|iphone's|meri|mera|current|ki|ka) )*(?:battery|charge|charging)"
        + "(?: (?:level|status|percentage|percent|life|left|kitni|kitna|hai|he|bachi|bacha|kya|check|karo|batao|dikhao|now|please|abhi))*"
        + "|how much (?:battery|charge)(?: (?:is|do|does|i|it|have|left|remaining|my|phone|iphone))*"
        + "|is (?:my |the )?(?:phone|iphone|battery|it) charging)$"

    /// The whole duration, or nil when a part of it is not understood: a shorter timer would be wrong without a word.
    static func durationSeconds(_ raw: String) -> Int? {
        let s = raw
            .replacingOccurrences(of: "\\b(?:half(?: an?)?|aadh[ae]) (?:hours?|ghant[ae])\\b", with: "30 minutes", options: .regularExpression)
            .replacingOccurrences(of: "\\ban? (?=\(unit))", with: "1 ", options: .regularExpression)
            .replacingOccurrences(of: "\\b([2-9])0 ([1-9])(?= ?\(unit))", with: "$1$2", options: .regularExpression)
        guard let re = try? NSRegularExpression(pattern: "(?<![\\d./])(\\d+(?:\\.\\d+)?)\\s*(\(unit))") else { return nil }
        var total = 0.0
        for m in re.matches(in: s, range: NSRange(s.startIndex..., in: s)) {
            guard let nr = Range(m.range(at: 1), in: s), let ur = Range(m.range(at: 2), in: s), let n = Double(s[nr]) else { return nil }
            let u = String(s[ur])
            if u.hasPrefix("h") || u.hasPrefix("g") { total += n * 3600 } else if u.hasPrefix("m") { total += n * 60 } else { total += n }
        }
        let rest = re.stringByReplacingMatches(in: s, range: NSRange(s.startIndex..., in: s), withTemplate: " ")
        if match(rest, "\\d|\\b(?:half|hundred|\(unit))") != nil { return nil }
        // A day at most, like the timers the PC and Gemini can ask for.
        return total >= 1 && total <= 86_400 ? Int(total) : nil
    }

    /// "remind me in 10 minutes to call mom". What it is about is only a label: it never acts and its numbers are not the time.
    private static func reminder(_ s: String) -> PhoneAction? {
        if match(s, "\(cancels).*\\bremind me\\b") != nil { return nil }
        let after = "(?: in (?:[\\d./ ]+|an? |half (?:an? )?)\(unit).*)?$"
        let label = s.contains("remind me") ? match(s, "\\bto (.+?)\(after)")?[1] ?? "" : ""
        let when = label.isEmpty ? s : s.replacingOccurrences(of: "to " + label, with: " ")
        return durationSeconds(when).map { .timer(seconds: $0, label: label) }
    }

    private static func alarm(_ s: String) -> PhoneAction? {
        if match(s, cancels) != nil || match(s, days) != nil { return nil }
        // "wake me in 20 minutes" is a countdown, not a clock time.
        if match(s, "\\b\(unit)") != nil { return durationSeconds(s).map { .timer(seconds: $0, label: "") } }
        return parseClock(s).map { .alarm(hour: $0.0, minute: $0.1, label: "") }
    }

    static func parse(_ raw: String) -> PhoneAction? {
        let s = normalize(raw).replacingOccurrences(of: lead, with: "", options: .regularExpression)
        guard !s.isEmpty else { return nil }

        // An explicit search wins over any keyword inside the query.
        if let m = match(words(raw).joined(separator: " "), "^(?:search for|search|look up)\\s+(.+)$") {
            return .search(m[1])
        }
        if s == "google maps" { return .openApp(s) }
        if let m = match(s, "^(?:search for|search|google|look up|dhundo|dhoondo)\\s+(.+)$") ?? match(s, "^(.+?)\\s+(?:search karo|google karo|dhundo|search kar)$") {
            return .search(m[1])
        }
        if let sum = Calculator.answer(raw) { return .calculate(sum) }
        if match(s, askTime) != nil { return .time }
        if match(s, askDate) != nil { return .date }
        if match(s, askBattery) != nil { return .battery }
        if match(s, question) != nil { return nil }

        // Before the torch and the calls, which a reminder may be about.
        if has(s, ["remind me", "yaad dila"]) { return reminder(s) }
        if match(s, "\\b(?:timer|countdown)\\b") != nil {
            return match(s, cancels) == nil ? durationSeconds(s).map { .timer(seconds: $0, label: "") } : nil
        }
        if match(s, "\\balarm\\b|\\bwake me\\b|\\bjaga") != nil { return alarm(s) }
        if match(s, "\\b(?:torch|torchlight|flashlight|flash light)\\b") != nil {
            return .torch(match(s, "\\b(?:off|band|bandh|bujh\\w*|stop|disable)\\b") == nil)
        }
        if has(s, ["brightness", "roshni"]) {
            if let m = match(s, "(\\d{1,3})\\s*%?"), let n = Int(m[1]) { return .brightness(min(100, n)) }
            if has(s, ["full", "max", "zyada", "high"]) { return .brightness(100) }
            if has(s, ["low", "min", "kam", "dim"]) { return .brightness(15) }
            return nil
        }
        if let m = match(s, "\\b(?:call|dial|phone laga|ring)\\s+(\\+?[\\d][\\d\\s\\-]{4,})") ?? match(s, "(\\+?[\\d][\\d\\s\\-]{4,})\\s+(?:ko\\s+)?(?:call|dial)") {
            return .dial(clean(m[1]))
        }
        // Short numbers such as 112 only as the whole sentence: "call 100 people" is not a number to dial.
        if let m = match(s, "^(?:call|dial|ring|phone laga(?:o)?)\\s+(\\d{3,4})(?: (?:now|please|karo|kar do|lagao))*$")
            ?? match(s, "^(\\d{3,4})\\s+(?:(?:ko|par|pe)\\s+)?(?:call|dial)(?: (?:now|please|karo|kar do|lagao))*$") {
            return .dial(m[1])
        }
        if let m = match(s, "^(?:open|launch|start|kholo|khol)\\s+(.+)$") ?? match(s, "^(.+?)\\s+(?:kholo|khol do|khol|open karo|chalu karo|chalao|open kar)$") {
            return openTarget(m[1].trimmingCharacters(in: .whitespaces))
        }
        return nil
    }

    static func clean(_ n: String) -> String {
        let plus = n.hasPrefix("+")
        return (plus ? "+" : "") + n.filter(\.isNumber)
    }

    static func parseClock(_ raw: String) -> (Int, Int)? {
        // "half past 6", "quarter to 7" and "paune 7" name another hour than the number they contain.
        if match(raw, "\\b(?:past|quarter|half|paune)\\b") != nil { return nil }
        let s = raw
            .replacingOccurrences(of: "\\b(?:saade|sade|saadhe) (\\d{1,2})\\b", with: "$1:30", options: .regularExpression)
            .replacingOccurrences(of: "\\b(?:sava|sawa) (\\d{1,2})\\b", with: "$1:15", options: .regularExpression)
            .replacingOccurrences(of: "\\b([2-5])0 ([1-9])\\b", with: "$1$2", options: .regularExpression)
        guard let m = match(s, "(?<!\\d)(\\d{1,2})(?:[:. ](\\d{2}))?(?!\\d)\\s*(a\\.?\\s?m\\b|p\\.?\\s?m\\b)?"), var h = Int(m[1]) else { return nil }
        let min = Int(m[2]) ?? 0
        if m[3].hasPrefix("a") {
            if h == 12 { h = 0 }
        } else if m[3].hasPrefix("p") {
            if h < 12 { h += 12 }
        } else if match(s, "\\b(?:raat|night|tonight)\\b") != nil {
            // 12 at night is midnight, and "raat 2 baje" comes after it.
            if h == 12 { h = 0 } else if (5...11).contains(h) { h += 12 }
        } else if match(s, "\\b(?:shaam|sham|dopahar|evening|afternoon)\\b") != nil {
            if h < 12 { h += 12 }
        } else if match(s, "\\b(?:subah|morning|savere)\\b") != nil, h == 12 {
            h = 0
        }
        guard (0...23).contains(h), (0...59).contains(min) else { return nil }
        return (h, min)
    }

    static func openTarget(_ name: String) -> PhoneAction? {
        if name.isEmpty { return nil }
        if apps[name] != nil { return .openApp(name) }
        // Only a spoken " dot " joins words: "st. louis" is a place and not a site.
        let n = name.replacingOccurrences(of: " dot ", with: ".")
        if n.range(of: "^[a-z0-9\\-]+(\\.[a-z0-9\\-]+)*\\.[a-z]{2,}(/\\S*)?$", options: .regularExpression) != nil,
           let u = URL(string: "https://" + n) {
            return .openURL(u)
        }
        let sites = ["google": "https://www.google.com", "wikipedia": "https://www.wikipedia.org",
                     "github": "https://github.com", "reddit": "https://www.reddit.com", "amazon": "https://www.amazon.in",
                     "flipkart": "https://www.flipkart.com"]
        if let u = sites[name], let url = URL(string: u) { return .openURL(url) }
        return nil
    }
}
