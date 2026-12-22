import CryptoKit
import Foundation

enum LinkFrame {
    case text(String)
    case data(Data)
}

protocol LinkTransport: AnyObject {
    func send(text: String) async throws
    func send(data: Data) async throws
    func receive() async throws -> LinkFrame
    func close()
}

/// Plain WebSocket. Confidentiality comes from the sealed frames above it.
final class WebSocketTransport: NSObject, LinkTransport {
    static let maxFrame = 4 * 1024 * 1024
    private let task: URLSessionWebSocketTask
    private let session: URLSession

    init(url: URL) {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.waitsForConnectivity = false
        // Must exceed the protocol's 60 s of silence; connect and handshake have their own deadline.
        cfg.timeoutIntervalForRequest = 100
        session = URLSession(configuration: cfg)
        task = session.webSocketTask(with: url)
        task.maximumMessageSize = Self.maxFrame
        super.init()
        task.resume()
    }

    func send(text: String) async throws { try await task.send(.string(text)) }
    func send(data: Data) async throws { try await task.send(.data(data)) }

    func receive() async throws -> LinkFrame {
        switch try await task.receive() {
        case .string(let s): return .text(s)
        case .data(let d): return .data(d)
        @unknown default: throw LinkError.proto("frame")
        }
    }

    func close() {
        task.cancel(with: .normalClosure, reason: nil)
        session.invalidateAndCancel()
    }
}

enum Handshake {
    /// Phone side. `mode` is "pair" or "device"; `psk` is the pairing secret or the device key.
    static func client(_ t: LinkTransport, mode: String, id: String, psk: Data,
                       ephemeral: P256.KeyAgreement.PrivateKey = P256.KeyAgreement.PrivateKey(),
                       nonce: Data = randomBytes(16)) async throws -> SealedChannel {
        let epk = ephemeral.publicKey.x963Representation
        try await t.send(text: JSON.encode(["t": "hello", "v": 1, "mode": mode, "id": id,
                                            "epk": B64.url(epk), "n": B64.url(nonce)]))
        guard case .text(let s) = try await t.receive(), let o = JSON.parse(s) else { throw LinkError.proto("hello") }
        if o["t"] as? String == "error" { throw LinkError.server(o["code"] as? String ?? "error") }
        guard o["t"] as? String == "hello",
              let pcEpk = (o["epk"] as? String).flatMap(B64.fromURL), pcEpk.count == 65,
              let pcN = (o["n"] as? String).flatMap(B64.fromURL), pcN.count == 16,
              let pcMac = (o["mac"] as? String).flatMap(B64.fromURL)
        else { throw LinkError.proto("hello") }
        let ss = try LinkCrypto.sharedSecret(ephemeral, peerX963: pcEpk)
        let th = LinkCrypto.transcript(mode: mode, id: id, epkPhone: epk, noncePhone: nonce, epkPC: pcEpk, noncePC: pcN)
        let k = LinkCrypto.derive(psk: psk, shared: ss, transcriptHash: th)
        guard LinkCrypto.macValid(pcMac, key: k.macPC, th: th) else { throw LinkError.badMac }
        try await t.send(text: JSON.encode(["t": "auth", "mac": B64.url(LinkCrypto.mac(key: k.macPhone, th: th))]))
        return SealedChannel(sendKey: k.phoneToPC, recvKey: k.pcToPhone)
    }
}

/// Sealed JSON messages. Sends are queued so frames leave in counter order.
final class SealedConnection {
    private let transport: LinkTransport
    private var channel: SealedChannel
    /// Guards `channel`: sends come from the main actor, receives from a child task.
    private let lock = NSLock()
    private var out: AsyncStream<Data>.Continuation?
    private var writer: Task<Void, Never>?

    init(_ t: LinkTransport, channel: SealedChannel) {
        transport = t
        self.channel = channel
        var cont: AsyncStream<Data>.Continuation!
        let stream = AsyncStream<Data> { cont = $0 }
        out = cont
        writer = Task { [t] in
            for await frame in stream {
                do { try await t.send(data: frame) } catch { t.close(); return }
            }
        }
    }

    func send(_ obj: [String: Any]) throws {
        let plain = Data(JSON.encode(obj).utf8)
        // Checked before sealing: a sealed but unsent frame would desync the counter.
        guard plain.count + 16 <= WebSocketTransport.maxFrame else { throw LinkError.tooLarge }
        lock.lock()
        defer { lock.unlock() }
        out?.yield(try channel.seal(plain))
    }

    private func open(_ frame: Data) throws -> Data {
        lock.lock()
        defer { lock.unlock() }
        return try channel.open(frame)
    }

    func receive() async throws -> [String: Any] {
        while true {
            switch try await transport.receive() {
            case .data(let d):
                let plain = try open(d)
                if let o = JSON.parse(plain) { return o }
            case .text:
                throw LinkError.proto("text after handshake")
            }
        }
    }

    func close() {
        out?.finish()
        writer?.cancel()
        transport.close()
    }
}
