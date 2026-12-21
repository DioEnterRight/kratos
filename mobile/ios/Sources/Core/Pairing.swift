import Foundation

struct PairingLink: Equatable, Identifiable {
    var id: String
    var key: Data
    var port: Int
    var hosts: [String]
    var name: String

    static func parse(_ raw: String) -> PairingLink? {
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
        let ok = hosts.allSatisfy { $0.range(of: "^[A-Za-z0-9._:\\-\\[\\]]{1,255}$", options: .regularExpression) != nil }
        guard !hosts.isEmpty, hosts.count <= 8, ok else { return nil }
        return PairingLink(id: id, key: key, port: port, hosts: hosts, name: String((q["n"] ?? "PC").prefix(60)))
    }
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

    init() {}
    init(_ o: [String: Any]) {
        name = o["name"] as? String ?? "PC"
        mode = o["mode"] as? String ?? "idle"
        brain = o["brain"] as? String ?? ""
        cpu = (o["cpu"] as? NSNumber)?.intValue ?? 0
        ram = (o["ram"] as? NSNumber)?.intValue ?? 0
        battery = (o["battery"] as? NSNumber)?.intValue
        halted = o["halted"] as? Bool ?? false
        pending = o["pending"] as? String
        screen = o["screen"] as? Bool ?? false
    }
}
