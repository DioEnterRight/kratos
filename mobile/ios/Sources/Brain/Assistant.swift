import Foundation
import Observation

enum Target: String, CaseIterable, Identifiable {
    case phone, pc
    var id: String { rawValue }
    var title: String { self == .phone ? "This iPhone" : "PC" }
}

/// Text from another app that a question is about. It is material to read and never becomes a command.
struct Quote: Equatable {
    let text: String
    /// Only the beginning fits.
    let clipped: Bool

    init?(_ raw: String) {
        let kept = String(String.UnicodeScalarView(raw.unicodeScalars.filter { $0 != "\0" }))
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !kept.isEmpty else { return nil }
        clipped = kept.unicodeScalars.count > LinkManager.maxQuote
        text = clipped ? String(String.UnicodeScalarView(kept.unicodeScalars.prefix(LinkManager.maxQuote))) : kept
    }
}

struct ChatMessage: Identifiable, Equatable {
    enum Role { case user, assistant }
    let id = UUID()
    var role: Role
    var text: String
    var target: Target = .phone
    var isError = false
    /// The shared text a question is about.
    var quote: String?
    /// Written from shared text, so it must not reach a later turn that can act.
    var fromQuote = false
}

@MainActor @Observable
final class Assistant {
    var messages: [ChatMessage] = []
    /// Requests in flight, so Stop can cancel them. A slow PC ask must not block "torch off".
    private var running: [UUID: (task: Task<Void, Never>, target: Target)] = [:]
    var busy: Bool { !running.isEmpty }
    var waitsForPC: Bool { running.values.contains { $0.target == .pc } }
    /// The user pressed Stop and has not asked for anything since.
    private(set) var stopped = false
    var target: Target = .phone
    /// Last answer on the PC tab.
    var pcReply: ChatMessage?

    @ObservationIgnored let settings: Settings
    @ObservationIgnored let link: LinkManager
    @ObservationIgnored let actions: DeviceActions
    @ObservationIgnored var speak: (String) -> Void = { _ in }
    /// Ends whatever is being spoken.
    @ObservationIgnored var hush: () -> Void = {}
    /// Replaced in tests.
    @ObservationIgnored var generate: (_ key: String, _ turns: [[String: Any]], _ quoting: Bool) async throws -> GeminiReply = {
        try await GeminiClient().generate(key: $0, turns: $1, quoting: $2)
    }

    private struct Answer {
        var text: String
        var isError = false
        var from: Target = .phone
    }

    init(settings: Settings, link: LinkManager, actions: DeviceActions) {
        self.settings = settings
        self.link = link
        self.actions = actions
    }

    var linked: Bool { link.status == .connected }

    func submit(_ raw: String, to t: Target? = nil, quote: Quote? = nil) async {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        // The switch is hidden without a paired PC, so a stale "PC" choice must not apply.
        let tgt = t ?? (link.pc == nil ? .phone : target)
        let history = messages
        stopped = false
        hush()
        messages.append(ChatMessage(role: .user, text: text, target: tgt, quote: quote?.text, fromQuote: quote != nil))
        let id = UUID()
        let task = Task {
            let a: Answer
            if let quote {
                a = await answer(text, about: quote, tgt)
            } else {
                a = await route(text, tgt, history: history)
            }
            guard !Task.isCancelled else { return }
            let m = ChatMessage(role: .assistant, text: a.text, target: a.from, isError: a.isError, fromQuote: quote != nil)
            messages.append(m)
            if tgt == .pc { pcReply = m }
            if settings.spoken, !a.isError { speak(a.text) }
        }
        running[id] = (task, tgt)
        await task.value
        running[id] = nil
    }

    /// Ends speech, cancels what this iPhone is waiting for and tells the PC to stop. False when the PC was not told.
    @discardableResult func stop() -> Bool {
        hush()
        if let waiting = running.values.first {
            let m = ChatMessage(role: .assistant, text: "Stopped.", target: waiting.target)
            messages.append(m)
            if waitsForPC { pcReply = m }
            cancelRunning()
        }
        stopped = true
        return link.cancel()
    }

    /// Listening again means the last Stop is over.
    func resume() { stopped = false }

    func clear() {
        cancelRunning()
        hush()
        messages = []
        pcReply = nil
        stopped = false
    }

    private func cancelRunning() {
        running.values.forEach { $0.task.cancel() }
        running = [:]
    }

    #if DEBUG
    /// Screenshot runs: something that runs until the app ends.
    func seedDemo(busy tgt: Target? = nil, stopped s: Bool = false) {
        stopped = s
        if let tgt { running[UUID()] = (Task { try? await Task.sleep(nanoseconds: 3_600_000_000_000) }, tgt) }
    }
    #endif

    private func route(_ text: String, _ tgt: Target, history: [ChatMessage]) async -> Answer {
        if tgt == .pc { return await askPC(text) }
        if let a = IntentParser.parse(text) {
            let r = await actions.run(a)
            return Answer(text: r.text, isError: !r.ok)
        }
        if let key = settings.geminiKey {
            do {
                return Answer(text: try await chat(key: key, text: text, history: history))
            } catch let e as URLError {
                if linked { return await askPC(text) }
                return Answer(text: Self.unreachable(e, "Offline I can still do timers, the torch, battery, time, calls and apps."), isError: true)
            } catch {
                return Answer(text: Self.plain(error), isError: true)
            }
        }
        if linked { return await askPC(text) }
        return Answer(text: "I can set timers and alarms, use the torch, check the battery, call and open apps or sites. For anything else, add a Gemini key in Settings or pair a PC.", isError: true)
    }

    /// A question about shared text. The text reaches a model only as fenced data in a turn without tools: here with
    /// Gemini, or on a PC that says it keeps the two apart. It is never parsed as a command and never joins `text`.
    private func answer(_ text: String, about quote: Quote, _ tgt: Target) async -> Answer {
        let key = settings.geminiKey
        if link.canQuote, tgt == .pc || key == nil { return await askPC(text, quote: quote.text) }
        if let key {
            do {
                let reply = try await generate(key, [GeminiClient.quoteTurn(text, quote: quote.text)], true)
                guard !reply.text.isEmpty else { throw GeminiError.empty }
                return Answer(text: reply.text)
            } catch let e as URLError {
                return Answer(text: Self.unreachable(e, "I need it to read shared text."), isError: true)
            } catch {
                return Answer(text: Self.plain(error), isError: true)
            }
        }
        if linked {
            return Answer(text: "Your PC cannot read shared text yet. Add a Gemini key in Settings to ask about it here.", isError: true)
        }
        if link.pc != nil {
            return Answer(text: "The PC is not connected right now. To ask about shared text without it, add a Gemini key in Settings.", isError: true)
        }
        return Answer(text: "To ask about shared text, add a Gemini key in Settings or pair a PC.", isError: true)
    }

    /// A slow answer is not a missing connection.
    private static func unreachable(_ e: URLError, _ offline: String) -> String {
        e.code == .timedOut ? "Gemini took too long to answer. Try again." : "No internet connection. " + offline
    }

    private static func plain(_ error: Error) -> String {
        (error as? LocalizedError)?.errorDescription ?? "Gemini could not answer that."
    }

    private func askPC(_ text: String, quote: String? = nil) async -> Answer {
        // A cancelled Gemini request surfaces as a network error: it must not fall through to the PC.
        guard !Task.isCancelled else { return Answer(text: "") }
        guard linked else {
            return Answer(text: link.pc == nil ? "No PC is paired. Pair one in Settings." : "The PC is not connected right now.",
                          isError: true, from: .pc)
        }
        do {
            let r = try await link.ask(text, quote: quote)
            return Answer(text: r.text.isEmpty ? (r.ok ? "Done." : "The PC could not do that.") : r.text, isError: !r.ok, from: .pc)
        } catch {
            return Answer(text: (error as? LocalizedError)?.errorDescription ?? "The PC did not answer.", isError: true, from: .pc)
        }
    }

    /// Gemini history: recent phone turns, without errors, starting with the user. These turns can use tools,
    /// so nothing written from shared text is among them.
    static func turns(history: [ChatMessage], text: String) -> [[String: Any]] {
        let past = history.filter { $0.target == .phone && !$0.isError && !$0.fromQuote }.suffix(8).drop { $0.role != .user }
        var turns: [[String: Any]] = past.map { ["role": $0.role == .user ? "user" : "model", "parts": [["text": $0.text]]] }
        turns.append(["role": "user", "parts": [["text": text]]])
        return turns
    }

    private func chat(key: String, text: String, history: [ChatMessage]) async throws -> String {
        var turns = Self.turns(history: history, text: text)
        var done: [String] = []
        for _ in 0..<4 {
            let r: GeminiReply
            do {
                r = try await generate(key, turns, false)
            } catch {
                // Actions already ran: report them instead of pretending nothing happened.
                if done.isEmpty { throw error }
                break
            }
            if r.calls.isEmpty { return r.text }
            turns.append(["role": "model", "parts": r.rawParts])
            var out: [[String: Any]] = []
            for c in r.calls {
                try Task.checkCancellation()
                var res = ActionResult(ok: false, text: "Unknown tool.")
                if let a = GeminiClient.action(for: c) { res = await actions.run(a) }
                done.append(res.text)
                var fr: [String: Any] = ["name": c.name, "response": ["ok": res.ok, "result": res.text]]
                if let id = c.id { fr["id"] = id }
                out.append(["functionResponse": fr])
            }
            turns.append(["role": "user", "parts": out])
        }
        return done.joined(separator: " ")
    }
}
