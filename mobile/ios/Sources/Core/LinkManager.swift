import Foundation
import Observation
import UIKit

struct PCEvent: Identifiable {
    let id = UUID()
    var kind: String
    var title: String
    var text: String
}

@MainActor @Observable
final class LinkManager {
    enum Status: Equatable {
        case unpaired, connecting, connected
        case offline(String)
    }

    static let account = "pc"
    nonisolated static let maxAsk = 4000
    nonisolated static let maxQuote = 4000
    /// Longest answer of the PC that is shown.
    nonisolated static let maxReply = 20_000

    private(set) var status: Status = .unpaired
    private(set) var pc: PairedPC?
    private(set) var state: PCState?
    private(set) var lastError: String?
    var pendingPairing: PairingLink?
    var events: [PCEvent] = []
    /// Last picture of the PC screen. Kept in memory only, and never past the pairing it came from.
    private(set) var picture: UIImage?

    /// Executes a `do` op from the PC. Set by the app model.
    @ObservationIgnored var onDo: ((_ op: String, _ args: [String: Any]) async -> ActionResult)?
    @ObservationIgnored var onEvent: ((PCEvent) -> Void)?
    @ObservationIgnored var capabilities: () -> [String] = { [] }
    /// A pairing was saved and its first session has not started yet.
    @ObservationIgnored var onPaired: (() -> Void)?

    @ObservationIgnored private let store: SecretStore
    @ObservationIgnored private let factory: (URL) -> LinkTransport
    @ObservationIgnored private let deviceName: String
    @ObservationIgnored private let appVersion: String
    @ObservationIgnored private var runTask: Task<Void, Never>?
    @ObservationIgnored private var conn: SealedConnection?
    @ObservationIgnored private var pending: [Int: CheckedContinuation<[String: Any], Error>] = [:]
    @ObservationIgnored private var nextID = 1
    @ObservationIgnored private var lastRx = Date()
    @ObservationIgnored private var demo = false
    /// The abilities the PC was told in this session's `hi`. It takes only one.
    @ObservationIgnored private var announced: [String] = []
    @ObservationIgnored private var renewal: Task<Void, Never>?
    /// Counts what was dropped, so a picture asked for earlier does not come back.
    @ObservationIgnored private var pictureEpoch = 0
    @ObservationIgnored private let firstRetry: Double
    /// Seconds until the next attempt. Only a session that really started brings it back down.
    @ObservationIgnored private(set) var retryDelay: Double

    init(store: SecretStore, deviceName: String? = nil, appVersion: String = "0.1.0", firstRetry: Double = 1,
         factory: @escaping (URL) -> LinkTransport = { WebSocketTransport(url: $0) }) {
        self.store = store
        self.deviceName = deviceName ?? UIDevice.current.name
        self.appVersion = appVersion
        self.factory = factory
        self.firstRetry = firstRetry
        retryDelay = firstRetry
        if let d = store.get(Self.account), let p = try? JSONDecoder().decode(PairedPC.self, from: d) {
            pc = p
        }
    }

    /// Whether the PC reads shared text as untrusted data next to a question.
    var canQuote: Bool { status == .connected && state?.can.contains("quote") == true }

    #if DEBUG
    /// Screenshot runs: a PC with fixed state, no networking.
    func seedDemo(_ p: PairedPC, state s: PCState, status st: Status = .connected, picture image: UIImage? = nil) {
        demo = true
        pc = p
        state = s
        status = st
        picture = image
    }
    #endif

    // MARK: lifecycle

    func start() {
        guard !demo, pc != nil, runTask == nil else { return }
        runTask = Task { [weak self] in await self?.loop() }
    }

    func stop() {
        runTask?.cancel()
        runTask = nil
        teardown()
        if pc != nil { status = .offline("Paused") }
    }

    /// Foreground or network change: reconnect now. `force` also replaces a link that looks connected
    /// (the network changed under it, so the socket is probably dead).
    func nudge(force: Bool = false) {
        guard !demo, pc != nil else { return }
        if !force, status == .connected { return }
        runTask?.cancel()
        runTask = nil
        teardown()
        status = .connecting
        start()
    }

    /// The user switched an ability on or off: link again with the new list, once the switches rest and no answer is due.
    func abilitiesChanged() {
        renewal?.cancel()
        renewal = Task { [weak self] in
            repeat {
                try? await Task.sleep(nanoseconds: 800_000_000)
                if Task.isCancelled { return }
            } while self?.pending.isEmpty == false
            guard let self, conn != nil, announced != capabilities() else { return }
            nudge(force: true)
        }
    }

    /// One word for the PC. What it did last is no news once the link is gone.
    var word: String {
        switch status {
        case .connected: return state?.word ?? "Ready"
        case .connecting: return "Connecting"
        default: return "Offline"
        }
    }

    private func teardown() {
        conn?.close()
        conn = nil
        failPending(LinkError.closed)
    }

    private func failPending(_ e: Error) {
        let p = pending
        pending = [:]
        for (_, c) in p { c.resume(throwing: e) }
    }

    func unpair() {
        runTask?.cancel()
        runTask = nil
        teardown()
        store.delete(Self.account)
        pc = nil
        forgetSession()
        status = .unpaired
        lastError = nil
    }

    /// What was shown belongs to one PC: none of it may appear under the next.
    private func forgetSession() {
        state = nil
        picture = nil
        events = []
    }

    func forgetPicture() {
        picture = nil
        pictureEpoch += 1
    }

    /// An answer from a KRATOS PC ("unknown", bad key) says more than a later unreachable host.
    private static func refusal(_ error: Error) -> LinkError? {
        switch error as? LinkError {
        case .server(let code): return .server(code)
        case .badMac: return .badMac
        default: return nil
        }
    }

    // MARK: pairing

    func pair(_ l: PairingLink) async throws {
        var last: Error = LinkError.timeout
        var refusal: LinkError?
        for host in l.hosts {
            try Task.checkCancellation()
            guard let url = linkURL(host: host, port: l.port) else { continue }
            let t = factory(url)
            do {
                let ch = try await withTimeout(10, onTimeout: { t.close() }) {
                    try await Handshake.client(t, mode: "pair", id: l.id, psk: l.key)
                }
                let c = SealedConnection(t, channel: ch)
                defer { c.close() }
                try c.send(["t": "pair", "name": deviceName, "platform": "ios", "app": appVersion])
                let m = try await withTimeout(10, onTimeout: { c.close() }) { try await c.receive() }
                if m["t"] as? String == "error" { throw LinkError.server(m["code"] as? String ?? "error") }
                guard m["t"] as? String == "paired", let id = m["id"] as? String, !id.isEmpty, id.count <= 64,
                      let key = m["key"] as? String, B64.fromURL(key)?.count == 32 else { throw LinkError.proto("paired") }
                let p = PairedPC(deviceId: id, key: key, hosts: l.hosts, port: l.port,
                                 name: cleanName(m["name"] as? String ?? "", fallback: l.name))
                // The user backed out while the PC was answering: keep nothing.
                try Task.checkCancellation()
                // Saved first: a pairing that would vanish on the next launch is a failure, said now.
                guard let saved = try? JSONEncoder().encode(p), store.set(saved, for: Self.account) else {
                    throw LinkError.storage
                }
                runTask?.cancel()
                runTask = nil
                teardown()
                pc = p
                forgetSession()
                lastError = nil
                onPaired?()
                start()
                return
            } catch LinkError.storage {
                t.close()
                throw LinkError.storage
            } catch {
                t.close()
                // A cancel closes the socket, so it arrives here as some other error.
                if Task.isCancelled { throw CancellationError() }
                last = error
                refusal = refusal ?? Self.refusal(error)
            }
        }
        if let refusal { throw refusal }
        throw last
    }

    // MARK: connection loop

    private func loop() async {
        retryDelay = firstRetry
        while !Task.isCancelled, let p = pc {
            status = .connecting
            var why = "Can't reach the PC. Check it is on and on the same Wi-Fi."
            var refusal: LinkError?
            var connectedOnce = false
            for host in p.hosts {
                if Task.isCancelled { return }
                do {
                    try await session(p, host: host) { connectedOnce = true }
                } catch is CancellationError {
                    return
                } catch LinkError.unpaired {
                    store.delete(Self.account)
                    pc = nil
                    forgetSession()
                    status = .unpaired
                    lastError = LinkError.unpaired.errorDescription
                    return
                } catch {
                    refusal = refusal ?? Self.refusal(error)
                    why = (error as? LinkError)?.errorDescription ?? "Can't reach the PC. Check it is on and on the same Wi-Fi."
                }
                if connectedOnce { break }
            }
            if Task.isCancelled { return }
            if !connectedOnce, let refusal { why = refusal.errorDescription ?? why }
            lastError = why
            status = .offline(why)
            if connectedOnce { retryDelay = firstRetry }
            try? await Task.sleep(nanoseconds: UInt64(retryDelay * 1_000_000_000))
            retryDelay = min(retryDelay * 2, 30)
        }
    }

    private func session(_ p: PairedPC, host: String, onConnected: () -> Void) async throws {
        guard let url = linkURL(host: host, port: p.port), let key = B64.fromURL(p.key) else { throw LinkError.proto("host") }
        let t = factory(url)
        let ch: SealedChannel
        do {
            ch = try await withTimeout(10, onTimeout: { t.close() }) {
                try await Handshake.client(t, mode: "device", id: p.deviceId, psk: key)
            }
        } catch {
            t.close()
            throw error
        }
        if Task.isCancelled {
            t.close()
            throw CancellationError()
        }
        let c = SealedConnection(t, channel: ch)
        conn = c
        lastRx = Date()
        defer {
            c.close()
            // A replaced session must not fail the requests of the one that replaced it.
            if conn === c {
                conn = nil
                failPending(LinkError.closed)
            }
        }
        announced = capabilities()
        try c.send(["t": "hi", "name": deviceName, "platform": "ios", "app": appVersion, "can": announced])
        let pinger = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 20_000_000_000)
                guard let self, !Task.isCancelled else { return }
                if Date().timeIntervalSince(self.lastRx) > 60 { c.close(); return }
                try? c.send(["t": "ping"])
            }
        }
        defer { pinger.cancel() }
        var first = true
        while true {
            let m = try await withTimeout(first ? 10 : 90, onTimeout: { c.close() }) { try await c.receive() }
            try Task.checkCancellation()
            lastRx = Date()
            if first {
                // The PC turned this phone away: that is not a link, so the next attempt waits longer.
                if m["t"] as? String == "error" { throw LinkError.server(m["code"] as? String ?? "error") }
                first = false
                status = .connected
                lastError = nil
                onConnected()
            }
            try handle(m, via: c)
        }
    }

    private func handle(_ m: [String: Any], via c: SealedConnection) throws {
        let t = m["t"] as? String ?? ""
        switch t {
        case "state":
            state = PCState(m)
        case "event":
            let e = PCEvent(kind: m["kind"] as? String ?? "info", title: cleanName(m["title"] as? String ?? "", fallback: "KRATOS"),
                            text: cleanText(m["text"] as? String ?? "", limit: 2000))
            events.append(e)
            if events.count > 50 { events.removeFirst() }
            onEvent?(e)
        case "unpaired":
            throw LinkError.unpaired
        case "do":
            guard let id = (m["id"] as? NSNumber)?.intValue, let op = m["op"] as? String else { return }
            let args = m["args"] as? [String: Any] ?? [:]
            Task { [weak self] in
                let r = await self?.onDo?(op, args) ?? ActionResult(ok: false, text: "not supported")
                var o: [String: Any] = ["t": "did", "id": id, "ok": r.ok, "text": r.text]
                if !r.data.isEmpty { o["data"] = r.data }
                try? c.send(o)
            }
        case "reply", "screen", "clip", "ok", "error":
            if let id = (m["id"] as? NSNumber)?.intValue, let k = pending.removeValue(forKey: id) {
                if t == "error" {
                    let code = m["code"] as? String ?? "error"
                    if code != "screen_off", let why = Self.words(m), !why.isEmpty {
                        k.resume(throwing: LinkError.refused(why))
                    } else {
                        k.resume(throwing: LinkError.server(code))
                    }
                } else {
                    k.resume(returning: m)
                }
            } else if t == "error" {
                lastError = Self.words(m) ?? LinkError.server(m["code"] as? String ?? "error").errorDescription
            }
        default:
            break
        }
    }

    /// What a message of the PC says, without characters that would turn its reading direction.
    private static func words(_ m: [String: Any]) -> String? {
        (m["text"] as? String).map { cleanText($0, limit: maxReply) }
    }

    // MARK: requests

    private func request(_ t: String, _ fields: [String: Any] = [:], timeout: Double = 30) async throws -> [String: Any] {
        guard status == .connected, let c = conn else { throw LinkError.closed }
        let id = nextID
        nextID += 1
        var o = fields
        o["t"] = t
        o["id"] = id
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (k: CheckedContinuation<[String: Any], Error>) in
            if Task.isCancelled {
                k.resume(throwing: CancellationError())
                return
            }
            pending[id] = k
            do { try c.send(o) } catch {
                pending[id] = nil
                k.resume(throwing: error)
                return
            }
            Task { [weak self] in
                try? await Task.sleep(nanoseconds: UInt64(timeout * 1_000_000_000))
                if let k = self?.pending.removeValue(forKey: id) { k.resume(throwing: LinkError.timeout) }
            }
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                self?.pending.removeValue(forKey: id)?.resume(throwing: CancellationError())
            }
        }
    }

    /// `text` is the user's own words. `quote` is text from another app: untrusted, and only for a PC that keeps
    /// the two apart. `ok` is false when the PC refused or needs approval at the PC.
    func ask(_ text: String, quote: String? = nil) async throws -> (text: String, ok: Bool) {
        guard text.unicodeScalars.count <= Self.maxAsk else { throw LinkError.tooLarge }
        var fields: [String: Any] = ["text": text]
        if let quote {
            guard canQuote else { throw LinkError.noQuote }
            guard quote.unicodeScalars.count <= Self.maxQuote else { throw LinkError.tooLarge }
            fields["quote"] = quote
        }
        let m = try await request("ask", fields, timeout: 120)
        return (Self.words(m) ?? "", m["ok"] as? Bool ?? true)
    }

    @discardableResult func cancel() -> Bool { fire("cancel") }
    @discardableResult func hardStop() -> Bool { fire("hard_stop") }

    private func fire(_ t: String) -> Bool {
        guard status == .connected, let c = conn else { return false }
        do { try c.send(["t": t]) } catch { return false }
        return true
    }

    func refreshPicture() async throws {
        let from = pc?.deviceId, epoch = pictureEpoch
        let m = try await request("screen")
        guard let s = m["jpeg"] as? String, let d = B64.std(s), let img = UIImage(data: d) else { throw LinkError.proto("screen") }
        guard pc?.deviceId == from, pictureEpoch == epoch else { return }
        picture = img
    }

    func clipGet() async throws -> String {
        let m = try await request("clip_get")
        return m["text"] as? String ?? ""
    }

    func clipSet(_ text: String) async throws { _ = try await request("clip_set", ["text": text]) }
}
