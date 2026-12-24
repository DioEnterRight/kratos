import Foundation

/// Offline arithmetic: "25 times 4", "15% of 2000", "2000 ka 10 percent". Anything else returns nil.
enum Calculator {
    private static let number = "(-?\\d+(?:\\.\\d+)?)"
    private static let filler = "\\b(?:what is|what's|whats|calculate|how much is|kitna hota hai|kitna hai|kitna hoga|equals)\\b|=|\\?"
    private static let spoken: [(String, String)] = [
        ("\\bmultiplied by\\b", "*"), ("\\btimes\\b", "*"), ("\\binto\\b", "*"), ("(?<=\\d)\\s*[x×]\\s*(?=\\d)", "*"),
        ("\\bdivided by\\b", "/"), ("÷", "/"), ("\\bplus\\b", "+"), ("\\bminus\\b", "-"), ("−", "-"),
        ("\\b(?:percent|pratishat)\\b", "%"),
    ]

    static func answer(_ raw: String) -> String? {
        var s = raw.lowercased()
            // The keyboard writes "What’s".
            .replacingOccurrences(of: "’", with: "'")
            .replacingOccurrences(of: "(?<=\\d),(?=\\d)", with: "", options: .regularExpression)
            .replacingOccurrences(of: filler, with: " ", options: .regularExpression)
        for (pattern, symbol) in spoken {
            s = s.replacingOccurrences(of: pattern, with: symbol, options: .regularExpression)
        }
        s = s.trimmingCharacters(in: .whitespacesAndNewlines)
        if let m = groups(s, "^\(number)\\s*%\\s*(?:of)\\s*\(number)$"), let p = Double(m[1]), let of = Double(m[2]) {
            return percent(p, of: of)
        }
        if let m = groups(s, "^\(number)\\s*ka\\s*\(number)\\s*%$"), let of = Double(m[1]), let p = Double(m[2]) {
            return percent(p, of: of)
        }
        return expression(s)
    }

    private static func percent(_ p: Double, of value: Double) -> String? {
        let result = value * p / 100
        return result.isFinite ? "\(text(p))% of \(text(value)) = \(text(result))" : nil
    }

    /// Numbers joined by + - * /, with the usual precedence.
    private static func expression(_ s: String) -> String? {
        // Dates and dashed numbers ("2026-12-22", "98765-43210") are not sums.
        if s.range(of: "^\\d{1,4}([-/.])\\d{1,2}\\1\\d{1,4}$", options: .regularExpression) != nil { return nil }
        if s.range(of: "[+*/]", options: .regularExpression) == nil,
           s.range(of: "\\d-", options: .regularExpression) != nil { return nil }
        let whole = "^-?\\d+(?:\\.\\d+)?(?:\\s*[-+*/]\\s*\\d+(?:\\.\\d+)?)+$"
        guard s.count <= 120, s.range(of: whole, options: .regularExpression) != nil,
              let tokens = try? NSRegularExpression(pattern: "\\d+(?:\\.\\d+)?|[-+*/]") else { return nil }
        var parts = tokens.matches(in: s, range: NSRange(s.startIndex..., in: s)).compactMap { Range($0.range, in: s).map { String(s[$0]) } }
        var sign = 1.0
        if parts.first == "-" {
            sign = -1
            parts.removeFirst()
        }
        guard let first = parts.first.flatMap(Double.init) else { return nil }
        var terms = [sign * first]
        var shown = text(sign * first)
        var i = 1
        while i + 1 < parts.count {
            let op = parts[i]
            guard let value = Double(parts[i + 1]) else { return nil }
            switch op {
            case "*": terms[terms.count - 1] *= value
            case "/":
                if value == 0 { return "I cannot divide by zero." }
                terms[terms.count - 1] /= value
            case "+": terms.append(value)
            default: terms.append(-value)
            }
            shown += " \(["*": "×", "/": "÷", "-": "−"][op] ?? op) \(text(value))"
            i += 2
        }
        let total = terms.reduce(0, +)
        return total.isFinite ? "\(shown) = \(text(total))" : nil
    }

    static func text(_ value: Double) -> String {
        if value == value.rounded(), abs(value) < 1e15 { return String(Int(value)) }
        let size = abs(value)
        if size < 1e-15 { return String(format: "%.6g", value) }
        // Six digits that count, so a small number is never shown as 0.
        var t = String(format: "%.\(size < 0.1 ? 5 - Int(floor(log10(size))) : 6)f", value)
        while t.hasSuffix("0") { t.removeLast() }
        if t.hasSuffix(".") { t.removeLast() }
        return t
    }

    private static func groups(_ s: String, _ pattern: String) -> [String]? {
        guard let re = try? NSRegularExpression(pattern: pattern),
              let m = re.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) else { return nil }
        return (0..<m.numberOfRanges).map { i in Range(m.range(at: i), in: s).map { String(s[$0]) } ?? "" }
    }
}
