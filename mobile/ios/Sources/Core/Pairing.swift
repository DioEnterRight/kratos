import Foundation
import Network

struct PairingLink: Equatable, Identifiable {
    var id: String
    var key: Data
    var port: Int
    var hosts: [String]
    var name: String

    /// `allowLoopback` is for tests against a server on the same machine; the app never sets it.
    static func parse(_ raw: String, allowLoopback: Bool = false) -> PairingLink? {
        guard let c = URLComponents(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
              c.scheme?.lowercased() == "kratos", c.host?.lowercased() == "pair" else { return nil }
        var q: [String: String] = [:]
        for item in c.queryItems ?? [] { if let v = item.value { q[item.name] = v } }
        guard q["v"] == "1", let id = q["i"], !id.isEmpty, id.count <= 64,
              let key = q["k"].flatMap(B64.fromURL), key.count == 32,
              let port = q["p"].flatMap({ Int($0) }), (1...65535).contains(port),
              let hostList = q["h"]
        else { return nil }
        let hosts = hostList.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        let ok = hosts.allSatisfy { isLocal(host: $0, allowLoopback: allowLoopback) }
        guard !hosts.isEmpty, hosts.count <= 8, ok else { return nil }
        return PairingLink(id: id, key: key, port: port, hosts: hosts, name: cleanName(q["n"] ?? ""))
    }

    /// A host on this network: a private, link-local, carrier-grade NAT (VPN) or unique-local IP literal,
    /// or a `.local` name. A pairing link must never be able to point the phone at the internet.
    static func isLocal(host: String, allowLoopback: Bool = false) -> Bool {
        guard host.utf8.count <= 255 else { return false }
        if host.range(of: "^([A-Za-z0-9_\\-]{1,63}\\.)+local$", options: [.regularExpression, .caseInsensitive]) != nil {
            return true
        }
        if host.range(of: "^\\d{1,3}(\\.\\d{1,3}){3}$", options: .regularExpression) != nil {
            let octets = host.split(separator: ".")
            // A leading zero means octal to the resolver: "010.0.0.1" is not in 10/8.
            guard octets.allSatisfy({ $0 == "0" || !$0.hasPrefix("0") }) else { return false }
            let parts = octets.compactMap { UInt8($0) }
            guard parts.count == 4 else { return false }
            let (a, b) = (parts[0], parts[1])
            if a == 127 { return allowLoopback }
            return a == 10 || (a == 172 && (16...31).contains(b)) || (a == 192 && b == 168)
                || (a == 169 && b == 254) || (a == 100 && (64...127).contains(b))
        }
        let bare = host.hasPrefix("[") && host.hasSuffix("]") ? String(host.dropFirst().dropLast()) : host
        guard bare.range(of: "^[0-9A-Fa-f:.]+$", options: .regularExpression) != nil,
              let v6 = IPv6Address(bare) else { return false }
        let bytes = [UInt8](v6.rawValue)
        if allowLoopback, bytes == [UInt8](repeating: 0, count: 15) + [1] { return true }
        return bytes[0] & 0xfe == 0xfc || (bytes[0] == 0xfe && bytes[1] & 0xc0 == 0x80)
    }
}

/// A name from outside, without control, newline or direction-changing characters.
func cleanName(_ raw: String, fallback: String = "PC") -> String {
    let banned: Set<Unicode.GeneralCategory> = [.control, .format, .lineSeparator, .paragraphSeparator]
    var kept = String.UnicodeScalarView()
    kept.append(contentsOf: raw.unicodeScalars.filter { !banned.contains($0.properties.generalCategory) })
    let name = String(String(kept).trimmingCharacters(in: .whitespaces).prefix(64))
    return name.isEmpty ? fallback : name
}

/// Longer text from the PC for a reply, a card or a notification: bounded, and without characters that change the reading
/// direction, which could make a file name in an approval read as another one. Joiners stay: Hindi needs them.
func cleanText(_ raw: String, limit: Int) -> String {
    let turning: Set<UInt32> = [0x061C, 0x200E, 0x200F, 0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2066, 0x2067, 0x2068, 0x2069]
    var kept = String.UnicodeScalarView()
    for scalar in raw.unicodeScalars.prefix(limit) where !turning.contains(scalar.value) {
        if scalar.properties.generalCategory != .control || scalar == "\n" || scalar == "\t" { kept.append(scalar) }
    }
    return String(kept).trimmingCharacters(in: .whitespacesAndNewlines)
}

func linkURL(host: String, port: Int) -> URL? {
    let h = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
    return URL(string: "ws://\(h):\(port)/link")
}

struct PairedPC: Codable, Equatable {
    var deviceId: String
    var key: String          // base64url, 32 bytes
    var hosts: [String]
    var port: Int
    var name: String
}

struct PCState: Equatable {
    var name = "PC"
    var mode = "idle"
    var brain = ""
    var cpu = 0
    var ram = 0
    var battery: Int?
    var halted = false
    var pending: String?
    var screen = false
    /// Optional abilities of this PC, such as "quote".
    var can: Set<String> = []

    init() {}

    /// Something runs on the PC that Stop would end.
    var running: Bool { !halted && ["thinking", "executing", "speaking"].contains(mode) }

    /// One word for the state. Waiting for approval matters more than what the PC does meanwhile.
    var word: String {
        if halted { return "Stopped" }
        if pending != nil { return "Needs your OK" }
        switch mode {
        case "listening": return "Listening"
        case "thinking": return "Thinking"
        case "executing": return "Working"
        case "speaking": return "Speaking"
        case "halted": return "Stopped"
        default: return "Ready"
        }
    }

    init(_ o: [String: Any]) {
        name = o["name"] as? String ?? "PC"
        mode = o["mode"] as? String ?? "idle"
        brain = o["brain"] as? String ?? ""
        cpu = (o["cpu"] as? NSNumber)?.intValue ?? 0
        ram = (o["ram"] as? NSNumber)?.intValue ?? 0
        battery = (o["battery"] as? NSNumber)?.intValue
        halted = o["halted"] as? Bool ?? false
        // An approval whose summary is nothing but odd characters still needs an OK.
        pending = (o["pending"] as? String).flatMap { raw -> String? in
            if raw.isEmpty { return nil }
            let text = cleanText(raw, limit: 1000)
            return text.isEmpty ? "Something on your PC" : text
        }
        screen = o["screen"] as? Bool ?? false
        can = Set(o["can"] as? [String] ?? [])
    }
}
