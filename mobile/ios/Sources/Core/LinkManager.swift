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

    private(set) var status: Status = .unpaired
    private(set) var pc: PairedPC?
    private(set) var state: PCState?
    private(set) var lastError: String?
    var pendingPairing: PairingLink?
    var events: [PCEvent] = []

    /// Executes a `do` op from the PC. Set by the app model.
    @ObservationIgnored var onDo: ((_ op: String, _ args: [String: Any]) async -> ActionResult)?
    @ObservationIgnored var onEvent: ((PCEvent) -> Void)?
    @ObservationIgnored var capabilities: () -> [String] = { [] }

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

    init(store: SecretStore, deviceName: String = UIDevice.current.name, appVersion: String = "0.1.0",
         factory: @escaping (URL) -> LinkTransport = { WebSocketTransport(url: $0) }) {
        self.store = store
        self.deviceName = deviceName
        self.appVersion = appVersion
        self.factory = factory
        if let d = store.get(Self.account), let p = try? JSONDecoder().decode(PairedPC.self, from: d) {
            pc = p
        }
    }

    /// Screenshot / preview mode: a linked PC with fixed state, no networking.
    func seedDemo(_ p: PairedPC, state s: PCState) {
        demo = true
        pc = p
        state = s
        status = .connected
    }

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

    /// Foreground or network change: reconnect now unless already connected.
    func nudge() {
        guard !demo, pc != nil else { return }
        if status == .connected { return }
        runTask?.cancel()
        runTask = nil
        teardown()
        start()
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
        state = nil
        status = .unpaired
        lastError = nil
    }

    // MARK: pairing

    func pair(_ l: PairingLink) async throws {
        var last: Error = LinkError.timeout
        for host in l.hosts {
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
                guard m["t"] as? String == "paired", let id = m["id"] as? String, let key = m["key"] as? String,
                      B64.fromURL(key)?.count == 32 else { throw LinkError.proto("paired") }
                let p = PairedPC(deviceId: id, key: key, hosts: l.hosts, port: l.port,
                                 name: (m["name"] as? String) ?? l.name)
                runTask?.cancel()
                runTask = nil
                teardown()
                store.set((try? JSONEncoder().encode(p)) ?? Data(), for: Self.account)
                pc = p
                pendingPairing = nil
                state = nil
                lastError = nil
                start()
                return
            } catch {
                t.close()
                last = error
            }
        }
        throw last
    }

    // MARK: connection loop

    private func loop() async {
        var backoff = 1.0
        while !Task.isCancelled, let p = pc {
            status = .connecting
            var why = "PC not reachable"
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
                    state = nil
                    status = .unpaired
                    lastError = LinkError.unpaired.errorDescription
                    return
                } catch {
                    why = (error as? LocalizedError)?.errorDescription ?? "Link lost"
                }
                if connectedOnce { break }
            }
            if Task.isCancelled { return }
            lastError = why
            status = .offline(why)
            if connectedOnce { backoff = 1 }
            try? await Task.sleep(nanoseconds: UInt64(backoff * 1_000_000_000))
            backoff = min(backoff * 2, 30)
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
        let c = SealedConnection(t, channel: ch)
        conn = c
        lastRx = Date()
        defer {
            c.close()
            if conn === c { conn = nil }
            failPending(LinkError.closed)
        }
        try c.send(["t": "hi", "name": deviceName, "platform": "ios", "app": appVersion, "can": capabilities()])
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
            lastRx = Date()
            if first {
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
            let e = PCEvent(kind: m["kind"] as? String ?? "info", title: m["title"] as? String ?? "KRATOS",
                            text: m["text"] as? String ?? "")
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
                    k.resume(throwing: LinkError.server(m["code"] as? String ?? "error"))
                } else {
                    k.resume(returning: m)
                }
            } else if t == "error" {
                lastError = m["text"] as? String ?? m["code"] as? String
            }
        default:
            break
        }
    }

    // MARK: requests

    private func request(_ t: String, _ fields: [String: Any] = [:], timeout: Double = 30) async throws -> [String: Any] {
        guard status == .connected, let c = conn else { throw LinkError.closed }
        let id = nextID
        nextID += 1
        var o = fields
        o["t"] = t
        o["id"] = id
        return try await withCheckedThrowingContinuation { (k: CheckedContinuation<[String: Any], Error>) in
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
    }

    func ask(_ text: String) async throws -> String {
        let m = try await request("ask", ["text": text], timeout: 120)
        return m["text"] as? String ?? ""
    }

    func cancel() { try? conn?.send(["t": "cancel"]) }
    func hardStop() { try? conn?.send(["t": "hard_stop"]) }

    func screen() async throws -> UIImage {
        let m = try await request("screen")
        guard let s = m["jpeg"] as? String, let d = B64.std(s), let img = UIImage(data: d) else { throw LinkError.proto("screen") }
        return img
    }

    func clipGet() async throws -> String {
        let m = try await request("clip_get")
        return m["text"] as? String ?? ""
    }

    func clipSet(_ text: String) async throws { _ = try await request("clip_set", ["text": text]) }
}
