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
    var busy = false
    var target: Target = .phone
    /// Last answer on the PC tab.
    var pcReply: ChatMessage?

    @ObservationIgnored let settings: Settings
    @ObservationIgnored let link: LinkManager
    @ObservationIgnored let actions: DeviceActions
    @ObservationIgnored var speak: (String) -> Void = { _ in }
    @ObservationIgnored private let gemini = GeminiClient()

    init(settings: Settings, link: LinkManager, actions: DeviceActions) {
        self.settings = settings
        self.link = link
        self.actions = actions
    }

    var linked: Bool { link.status == .connected }

    func submit(_ raw: String, to t: Target? = nil) async {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !busy else { return }
        let tgt = t ?? target
        messages.append(ChatMessage(role: .user, text: text, target: tgt))
        busy = true
        let (reply, bad) = await route(text, tgt)
        busy = false
        let m = ChatMessage(role: .assistant, text: reply, target: tgt, isError: bad)
        messages.append(m)
        if tgt == .pc { pcReply = m }
        if settings.spoken, !bad { speak(reply) }
    }

    private func route(_ text: String, _ tgt: Target) async -> (String, Bool) {
        if tgt == .pc { return await askPC(text) }
        if let a = IntentParser.parse(text) {
            let r = await actions.run(a)
            return (r.text, !r.ok)
        }
        if let key = settings.geminiKey {
            do { return (try await chat(key: key), false) } catch {
                return ((error as? LocalizedError)?.errorDescription ?? "Gemini failed.", true)
            }
        }
        if linked {
            let (r, bad) = await askPC(text)
            return (bad ? r : "Asked the PC: " + r, bad)
        }
        return ("I can do timers, alarms, torch, battery, time, calls and opening apps or sites offline. For anything else, add a Gemini key in Settings or link a PC.", true)
    }

    private func askPC(_ text: String) async -> (String, Bool) {
        guard linked else { return (link.pc == nil ? "No PC linked. Pair one in Settings." : "The PC is not connected right now.", true) }
        do { return (try await link.ask(text), false) } catch {
            return ((error as? LocalizedError)?.errorDescription ?? "The PC did not answer.", true)
        }
    }

    private func chat(key: String) async throws -> String {
        var turns: [[String: Any]] = []
        for m in messages.suffix(9).dropLast() where m.target == .phone {
            turns.append(["role": m.role == .user ? "user" : "model", "parts": [["text": m.text]]])
        }
        turns.append(["role": "user", "parts": [["text": messages.last?.text ?? ""]]])
        for _ in 0..<4 {
            let r = try await gemini.generate(key: key, turns: turns, canAskPC: linked)
            if r.calls.isEmpty { return r.text }
            turns.append(["role": "model", "parts": r.rawParts])
            var out: [[String: Any]] = []
            for c in r.calls {
                var res = ActionResult(ok: false, text: "Unknown tool.")
                if c.name == "ask_pc", linked, let q = c.args["text"] as? String {
                    do { res = ActionResult(ok: true, text: try await link.ask(q)) } catch { res = ActionResult(ok: false, text: "PC did not answer.") }
                } else if let a = GeminiClient.action(for: c) {
                    res = await actions.run(a)
                }
                out.append(["functionResponse": ["name": c.name, "response": ["ok": res.ok, "result": res.text]]])
            }
            turns.append(["role": "user", "parts": out])
        }
        return "Done."
    }
}
