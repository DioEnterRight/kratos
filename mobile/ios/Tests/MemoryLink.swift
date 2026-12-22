import CryptoKit
import Foundation
import XCTest
@testable import Kratos

/// In-memory WebSocket stand-in.
final class MemoryTransport: LinkTransport {
    var peer: MemoryTransport?
    private var iterator: AsyncStream<LinkFrame>.AsyncIterator
    private let continuation: AsyncStream<LinkFrame>.Continuation

    init() {
        var c: AsyncStream<LinkFrame>.Continuation!
        let s = AsyncStream<LinkFrame> { c = $0 }
        continuation = c
        iterator = s.makeAsyncIterator()
    }

    static func pair() -> (MemoryTransport, MemoryTransport) {
        let a = MemoryTransport(), b = MemoryTransport()
        a.peer = b
        b.peer = a
        return (a, b)
    }

    func send(text: String) async throws { peer?.continuation.yield(.text(text)) }
    func send(data: Data) async throws { peer?.continuation.yield(.data(data)) }
    func receive() async throws -> LinkFrame {
        guard let f = await iterator.next() else { throw LinkError.closed }
        return f
    }
    func close() {
        continuation.finish()
        peer?.continuation.finish()
    }
}

/// A Keychain that refuses writes.
final class ReadOnlyStore: SecretStore {
    func get(_ account: String) -> Data? { nil }
    @discardableResult func set(_ data: Data, for account: String) -> Bool { false }
    func delete(_ account: String) {}
}

/// The PC role of KRATOS Link v1, just enough for tests.
final class FakePC: @unchecked Sendable {
    let pairingId = "p-test"
    let pairingKey = randomBytes(32)
    var devices: [String: Data] = [:]
    var didReceived: [[String: Any]] = []
    var hiCaps: [String] = []
    var asked: [String] = []
    var cancels = 0
    var sendTamperedAfterHi = false

    func accept(_ t: LinkTransport) { Task { try? await self.serve(t) } }

    func handshake(_ t: LinkTransport) async throws -> (SealedConnection, String)? {
        guard case .text(let s) = try await t.receive(), let h = JSON.parse(s),
              let mode = h["mode"] as? String, let id = h["id"] as? String,
              let epkPhone = (h["epk"] as? String).flatMap(B64.fromURL), let nPhone = (h["n"] as? String).flatMap(B64.fromURL)
        else { return nil }
        let psk: Data? = mode == "pair" ? (id == pairingId ? pairingKey : nil) : devices[id]
        guard let psk else {
            try await t.send(text: JSON.encode(["t": "error", "code": "unknown"]))
            return nil
        }
        let priv = P256.KeyAgreement.PrivateKey()
        let nPC = randomBytes(16)
        let epk = priv.publicKey.x963Representation
        let ss = try LinkCrypto.sharedSecret(priv, peerX963: epkPhone)
        let th = LinkCrypto.transcript(mode: mode, id: id, epkPhone: epkPhone, noncePhone: nPhone, epkPC: epk, noncePC: nPC)
        let k = LinkCrypto.derive(psk: psk, shared: ss, transcriptHash: th)
        try await t.send(text: JSON.encode(["t": "hello", "v": 1, "epk": B64.url(epk), "n": B64.url(nPC),
                                            "mac": B64.url(LinkCrypto.mac(key: k.macPC, th: th))]))
        guard case .text(let a) = try await t.receive(), let ao = JSON.parse(a),
              let mac = (ao["mac"] as? String).flatMap(B64.fromURL),
              LinkCrypto.macValid(mac, key: k.macPhone, th: th) else { return nil }
        return (SealedConnection(t, channel: SealedChannel(sendKey: k.pcToPhone, recvKey: k.phoneToPC)), mode)
    }

    func serve(_ t: LinkTransport) async throws {
        guard let (c, mode) = try await handshake(t) else { return }
        if mode == "pair" {
            let m = try await c.receive()
            guard m["t"] as? String == "pair" else { return }
            let key = randomBytes(32)
            devices["d-test"] = key
            try c.send(["t": "paired", "id": "d-test", "key": B64.url(key), "name": "TEST-PC"])
            try await Task.sleep(nanoseconds: 300_000_000)
            c.close()
            return
        }
        while true {
            let m = try await c.receive()
            switch m["t"] as? String {
            case "hi":
                hiCaps = m["can"] as? [String] ?? []
                try c.send(["t": "state", "name": "TEST-PC", "mode": "idle", "brain": "test", "cpu": 3, "ram": 40,
                            "battery": NSNull(), "halted": false, "pending": NSNull(), "screen": true])
                try c.send(["t": "do", "id": 7, "op": "battery", "args": [String: Any]()])
            case "ask":
                let text = m["text"] as? String ?? ""
                asked.append(text)
                // "slow" is never answered, for Stop.
                if text != "slow" { try c.send(["t": "reply", "id": m["id"] ?? 0, "text": "echo: \(text)", "ok": text != "fail"]) }
            case "cancel": cancels += 1
            case "did": didReceived.append(m)
            case "ping": try c.send(["t": "pong"])
            default: break
            }
        }
    }
}

@MainActor
func waitFor(_ timeout: Double = 5, _ what: String = "condition", _ cond: () -> Bool) async throws {
    let end = Date().addingTimeInterval(timeout)
    while !cond() {
        if Date() > end { XCTFail("timed out waiting for \(what)"); throw LinkError.timeout }
        try await Task.sleep(nanoseconds: 40_000_000)
    }
}
