import Foundation
import Observation

enum Target: String, CaseIterable, Identifiable {
    case phone, pc
    var id: String { rawValue }
    var title: String { self == .phone ? "This iPhone" : "PC" }
}

struct ChatMessage: Identifiable, Equatable {
    enum Role { case user, assistant }
    let id = UUID()
    var role: Role
    var text: String
    var target: Target = .phone
    var isError = false
}

@MainActor @Observable
final class Assistant {
    var messages: [ChatMessage] = []
    /// Requests in flight, so Stop can cancel them. A slow PC ask must not block "torch off".
    private var running: [UUID: (task: Task<Void, Never>, target: Target)] = [:]
    var busy: Bool { !running.isEmpty }
    var target: Target = .phone
    /// Last answer on the PC tab.
    var pcReply: ChatMessage?

    @ObservationIgnored let settings: Settings
    @ObservationIgnored let link: LinkManager
    @ObservationIgnored let actions: DeviceActions
    @ObservationIgnored var speak: (String) -> Void = { _ in }
    @ObservationIgnored private let gemini = GeminiClient()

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

    func submit(_ raw: String, to t: Target? = nil) async {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        // The switch is hidden without a paired PC, so a stale "PC" choice must not apply.
        let tgt = t ?? (link.pc == nil ? .phone : target)
        let history = messages
        messages.append(ChatMessage(role: .user, text: text, target: tgt))
        let id = UUID()
        let task = Task {
            let a = await route(text, tgt, history: history)
            // Stopped or cleared: the late answer is dropped.
            guard !Task.isCancelled else { return }
            let m = ChatMessage(role: .assistant, text: a.text, target: a.from, isError: a.isError)
            messages.append(m)
            if tgt == .pc { pcReply = m }
            if settings.spoken, !a.isError { speak(a.text) }
        }
        running[id] = (task, tgt)
        await task.value
        running[id] = nil
    }

    /// Cancels what this iPhone is waiting for and tells the PC to stop. False when the PC was not told.
    @discardableResult func stop() -> Bool {
        if let waiting = running.values.first {
            let m = ChatMessage(role: .assistant, text: "Stopped.", target: waiting.target)
            messages.append(m)
            if running.values.contains(where: { $0.target == .pc }) { pcReply = m }
            cancelRunning()
        }
        return link.cancel()
    }

    func clear() {
        cancelRunning()
        messages = []
        pcReply = nil
    }

    private func cancelRunning() {
        running.values.forEach { $0.task.cancel() }
        running = [:]
    }

    private func route(_ text: String, _ tgt: Target, history: [ChatMessage]) async -> Answer {
        if tgt == .pc { return await askPC(text) }
        if let a = IntentParser.parse(text) {
            let r = await actions.run(a)
            return Answer(text: r.text, isError: !r.ok)
        }
        if let key = settings.geminiKey {
            do {
                return Answer(text: try await chat(key: key, text: text, history: history))
            } catch is URLError {
                if linked { return await askPC(text) }
                return Answer(text: "No internet connection. Offline I can still do timers, the torch, battery, time, calls and apps.", isError: true)
            } catch {
                return Answer(text: (error as? LocalizedError)?.errorDescription ?? "Gemini could not answer that.", isError: true)
            }
        }
        if linked { return await askPC(text) }
        return Answer(text: "I can set timers and alarms, use the torch, check the battery, call and open apps or sites. For anything else, add a Gemini key in Settings or pair a PC.", isError: true)
    }

    private func askPC(_ text: String) async -> Answer {
        // A cancelled Gemini request surfaces as a network error: it must not fall through to the PC.
        guard !Task.isCancelled else { return Answer(text: "") }
        guard linked else {
            return Answer(text: link.pc == nil ? "No PC is paired. Pair one in Settings." : "The PC is not connected right now.",
                          isError: true, from: .pc)
        }
        do {
            let r = try await link.ask(text)
            return Answer(text: r.text.isEmpty ? (r.ok ? "Done." : "The PC could not do that.") : r.text, isError: !r.ok, from: .pc)
        } catch {
            return Answer(text: (error as? LocalizedError)?.errorDescription ?? "The PC did not answer.", isError: true, from: .pc)
        }
    }

    /// Gemini history: recent phone turns, without errors, starting with the user.
    static func turns(history: [ChatMessage], text: String) -> [[String: Any]] {
        let past = history.filter { $0.target == .phone && !$0.isError }.suffix(8).drop { $0.role != .user }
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
                r = try await gemini.generate(key: key, turns: turns)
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
