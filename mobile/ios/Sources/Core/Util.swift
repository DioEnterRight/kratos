import Foundation

enum B64 {
    static func url(_ d: Data) -> String {
        d.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func fromURL(_ s: String) -> Data? {
        var t = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        while t.count % 4 != 0 { t += "=" }
        return Data(base64Encoded: t)
    }

    /// Standard base64 (used only for the screen JPEG).
    static func std(_ s: String) -> Data? {
        Data(base64Encoded: s, options: .ignoreUnknownCharacters)
    }
}

enum JSON {
    static func encode(_ o: [String: Any]) -> String {
        guard let d = try? JSONSerialization.data(withJSONObject: o, options: [.withoutEscapingSlashes, .sortedKeys]),
              let s = String(data: d, encoding: .utf8) else { return "{}" }
        return s
    }

    static func parse(_ s: String) -> [String: Any]? { parse(Data(s.utf8)) }

    static func parse(_ d: Data) -> [String: Any]? {
        (try? JSONSerialization.jsonObject(with: d)) as? [String: Any]
    }
}

func randomBytes(_ n: Int) -> Data {
    var g = SystemRandomNumberGenerator()
    return Data((0..<n).map { _ in UInt8.random(in: 0...255, using: &g) })
}

struct Box<T>: @unchecked Sendable { let v: T }

/// Runs `op` and fails with `.timeout` after `seconds`. `onTimeout` must unblock `op` (close the socket);
/// it also runs when the calling task is cancelled, because a socket read ignores cancellation.
func withTimeout<T>(_ seconds: Double, onTimeout: @escaping () -> Void = {}, _ op: @escaping () async throws -> T) async throws -> T {
    let unblock = Box(v: onTimeout)
    let r: Box<T> = try await withTaskCancellationHandler {
        try await withThrowingTaskGroup(of: Box<T>.self) { group in
            group.addTask { Box(v: try await op()) }
            group.addTask {
                try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
                unblock.v()
                throw LinkError.timeout
            }
            guard let first = try await group.next() else { throw LinkError.closed }
            group.cancelAll()
            return first
        }
    } onCancel: {
        unblock.v()
    }
    return r.v
}
