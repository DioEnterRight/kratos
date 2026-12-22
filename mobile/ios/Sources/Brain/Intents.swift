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
        "nine": "9", "ten": "10", "fifteen": "15", "twenty": "20", "thirty": "30", "forty": "40", "sixty": "60",
        "ek": "1", "teen": "3", "char": "4", "chaar": "4", "paanch": "5", "panch": "5", "chhe": "6", "saat": "7",
        "aath": "8", "nau": "9", "das": "10", "pandrah": "15", "bees": "20", "tees": "30",
    ]

    /// Hindi speech recognition writes Devanagari; map the command words onto the Hinglish ones.
    static let devanagari: [String: String] = [
        "टॉर्च": "torch", "फ्लैशलाइट": "flashlight", "बैटरी": "battery", "टाइमर": "timer", "अलार्म": "alarm",
        "मिनट": "minute", "घंटा": "ghanta", "घंटे": "ghante", "सेकंड": "second", "सेकेंड": "second",
        "बंद": "band", "चालू": "chalu", "जलाओ": "jalao", "बुझाओ": "bujhao", "करो": "karo", "खोलो": "kholo", "लगाओ": "lagao",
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
        return w.joined(separator: " ")
    }

    private static func has(_ s: String, _ words: [String]) -> Bool { words.contains { s.contains($0) } }

    private static func match(_ s: String, _ pattern: String) -> [String]? {
        guard let re = try? NSRegularExpression(pattern: pattern),
              let m = re.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) else { return nil }
        return (0..<m.numberOfRanges).map { i in
            Range(m.range(at: i), in: s).map { String(s[$0]) } ?? ""
        }
    }

    static func durationSeconds(_ s: String) -> Int? {
        guard let re = try? NSRegularExpression(pattern: "(\\d+(?:\\.\\d+)?)\\s*(hours?|hrs?|ghant[ae]?|minutes?|mins?|minute|seconds?|secs?|sekand)") else { return nil }
        var total = 0.0
        var found = false
        for m in re.matches(in: s, range: NSRange(s.startIndex..., in: s)) {
            guard let nr = Range(m.range(at: 1), in: s), let ur = Range(m.range(at: 2), in: s), let n = Double(s[nr]) else { continue }
            let u = String(s[ur])
            found = true
            if u.hasPrefix("h") || u.hasPrefix("g") { total += n * 3600 } else if u.hasPrefix("m") { total += n * 60 } else { total += n }
        }
        return found && total >= 1 ? Int(total) : nil
    }

    static func parse(_ raw: String) -> PhoneAction? {
        let s = normalize(raw)
        guard !s.isEmpty else { return nil }

        // An explicit search wins over any keyword inside the query.
        if let m = match(words(raw).joined(separator: " "), "^(?:search for|search|look up)\\s+(.+)$") {
            return .search(m[1])
        }
        if has(s, ["torch", "flashlight", "flash light"]) {
            let off = has(s, [" off", "band", "bandh", "bujh", "stop", "disable"]) || s.hasSuffix("off")
            return .torch(!off)
        }
        if has(s, ["timer", "countdown", "remind me", "yaad dila"]), let secs = durationSeconds(s) {
            let label = s.contains("remind me") ? match(s, "\\bto (.+?)(?: in \\d.*)?$")?[1] ?? "" : ""
            return .timer(seconds: secs, label: label)
        }
        if has(s, ["alarm", "wake me", "jaga"]) {
            if let h = parseClock(s) { return .alarm(hour: h.0, minute: h.1, label: "") }
            return nil
        }
        if has(s, ["battery", "charge kitna", "charging"]) { return .battery }
        if has(s, ["brightness", "roshni"]) {
            if let m = match(s, "(\\d{1,3})\\s*%?"), let n = Int(m[1]) { return .brightness(min(100, n)) }
            if has(s, ["full", "max", "zyada", "high"]) { return .brightness(100) }
            if has(s, ["low", "min", "kam", "dim"]) { return .brightness(15) }
            return nil
        }
        if match(s, "\\b(what time|what('s| is)? the time|current time|tell me the time|time (kya|batao|bata)|kya time|kitne baje|samay kya|time please)\\b") != nil {
            return .time
        }
        if match(s, "\\b(today'?s date|what('s| is)? the date|what day|which day|aaj (ki )?(kya )?(date|tarikh)|tarikh|kaun sa din|date (kya|batao))\\b") != nil {
            return .date
        }
        if let sum = Calculator.answer(raw) { return .calculate(sum) }
        if let m = match(s, "\\b(?:call|dial|phone laga|ring)\\s+(\\+?[\\d][\\d\\s\\-]{4,})") ?? match(s, "(\\+?[\\d][\\d\\s\\-]{4,})\\s+(?:ko\\s+)?(?:call|dial)") {
            return .dial(clean(m[1]))
        }
        if let m = match(s, "^(?:open|launch|start|kholo|khol)\\s+(.+)$") ?? match(s, "^(.+?)\\s+(?:kholo|khol do|khol|open karo|chalu karo|chalao|open kar)$") {
            return openTarget(m[1].trimmingCharacters(in: .whitespaces))
        }
        if s == "google maps" { return .openApp(s) }
        if let m = match(s, "^(?:search for|search|google|look up|dhundo|dhoondo)\\s+(.+)$") ?? match(s, "^(.+?)\\s+(?:search karo|google karo|dhundo|search kar)$") {
            let q = m[1].trimmingCharacters(in: .whitespaces)
            return q.isEmpty ? nil : .search(q)
        }
        return nil
    }

    static func clean(_ n: String) -> String {
        let plus = n.hasPrefix("+")
        return (plus ? "+" : "") + n.filter(\.isNumber)
    }

    static func parseClock(_ s: String) -> (Int, Int)? {
        guard let m = match(s, "(\\d{1,2})(?::(\\d{2}))?\\s*(am|pm|baje)?") else { return nil }
        guard var h = Int(m[1]) else { return nil }
        let min = Int(m[2]) ?? 0
        let pm = m[3] == "pm" || has(s, ["shaam", "raat", "dopahar", "evening", "night", "afternoon"])
        let am = m[3] == "am" || has(s, ["subah", "morning", "savere"])
        if pm && h < 12 { h += 12 }
        if am && h == 12 { h = 0 }
        guard (0...23).contains(h), (0...59).contains(min) else { return nil }
        return (h, min)
    }

    static func openTarget(_ name: String) -> PhoneAction? {
        if name.isEmpty { return nil }
        if apps[name] != nil { return .openApp(name) }
        let n = name.replacingOccurrences(of: " ", with: "")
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
