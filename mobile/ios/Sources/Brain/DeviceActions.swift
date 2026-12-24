import AVFoundation
import AudioToolbox
import Foundation
import Observation
import UIKit
import UniformTypeIdentifiers
import UserNotifications

struct ActionResult {
    var ok: Bool
    var text: String
    var data: [String: Any] = [:]
}

/// Everything the phone can do on its own. Used by local intents, Gemini tools and PC `do` ops.
@MainActor @Observable
final class DeviceActions {
    nonisolated static let allowedURLSchemes: Set<String> = ["http", "https", "tel", "mailto", "geo"]
    /// `do` ops this build can run; the user can switch each one off.
    nonisolated static let supportedOps = ["notify", "say", "ring", "open_url", "torch", "clip_set", "clip_get", "battery", "timer", "alarm", "dial"]
    /// On until switched off. The clipboard and links reach further, so the user turns those on.
    nonisolated static let defaultOps = supportedOps.filter { !["open_url", "clip_set", "clip_get"].contains($0) }

    /// True while a PC-requested ring is sounding; the UI offers a stop button.
    private(set) var ringing = false
    /// False when nothing is spoken, because the microphone is listening.
    @ObservationIgnored var speak: (String) -> Bool = { _ in false }
    @ObservationIgnored private var ringTimer: Timer?
    @ObservationIgnored private var ringsLeft = 0

    var isActive: Bool { UIApplication.shared.applicationState == .active }

    func run(_ a: PhoneAction) async -> ActionResult {
        switch a {
        case .timer(let s, let label): return await timer(seconds: s, label: label)
        case .alarm(let h, let m, let label): return await alarm(hour: h, minute: m, label: label)
        case .torch(let on): return torch(on)
        case .battery: return battery()
        case .brightness(let p): return brightness(p)
        case .time:
            let f = DateFormatter()
            f.timeStyle = .short
            f.dateStyle = .none
            return ActionResult(ok: true, text: f.string(from: Date()))
        case .date:
            let f = DateFormatter()
            f.dateStyle = .full
            f.timeStyle = .none
            return ActionResult(ok: true, text: f.string(from: Date()))
        case .calculate(let sum): return ActionResult(ok: true, text: sum)
        case .openURL(let u):
            let r = await open(u)
            guard r.ok, let host = u.host else { return r }
            return ActionResult(ok: true, text: "Opening \(host).")
        case .search(let q):
            var c = URLComponents(string: "https://www.google.com/search")!
            c.queryItems = [URLQueryItem(name: "q", value: q)]
            guard let u = c.url else { return ActionResult(ok: false, text: "Bad search.") }
            let r = await open(u)
            return r.ok ? ActionResult(ok: true, text: "Searching for “\(q)”.") : r
        case .openApp(let name): return await openApp(name)
        case .dial(let n):
            let num = IntentParser.clean(n)
            guard num.count >= 3, let u = URL(string: "tel:\(num)") else { return ActionResult(ok: false, text: "That number looks wrong.") }
            let r = await open(u)
            return r.ok ? ActionResult(ok: true, text: "Opened the call sheet for \(num). Tap Call to dial.") : r
        case .notify(let title, let text):
            let ok = await schedule(title: title, body: text, after: 1, category: Notifier.fromPC)
            return ActionResult(ok: ok, text: ok ? "Notified." : "Notifications are off for KRATOS.")
        case .say(let t):
            if t.isEmpty { return ActionResult(ok: false, text: "There was nothing to say.") }
            guard speak(t) else { return ActionResult(ok: false, text: "The phone is listening right now, so nothing was spoken.") }
            return ActionResult(ok: true, text: "Spoken.")
        case .ring(let on): return ring(on)
        case .clipSet(let t):
            guard isActive else { return ActionResult(ok: false, text: "Open KRATOS on the phone to use the clipboard.") }
            Self.copyFromPC(t)
            return ActionResult(ok: true, text: "Clipboard set.")
        case .clipGet:
            guard isActive else { return ActionResult(ok: false, text: "Open KRATOS on the phone to use the clipboard.") }
            let t = UIPasteboard.general.string ?? ""
            return ActionResult(ok: true, text: t, data: ["text": t])
        }
    }

    /// PC `do` op: only listed, switched-on ops; strict argument checks.
    func runDo(op: String, args: [String: Any], allowed: Set<String>) async -> ActionResult {
        guard Self.supportedOps.contains(op) else { return ActionResult(ok: false, text: "Not supported on iPhone: \(op)") }
        guard allowed.contains(op) else { return ActionResult(ok: false, text: "Switched off on this phone: \(op)") }
        func int(_ k: String) -> Int? { (args[k] as? NSNumber)?.intValue }
        func str(_ k: String) -> String? { args[k] as? String }
        /// Words the PC wants shown or spoken here.
        func words(_ k: String) -> String { cleanText(str(k) ?? "", limit: 2000) }
        switch op {
        case "notify": return await run(.notify(title: cleanName(str("title") ?? "", fallback: "KRATOS"), text: words("text")))
        case "say": return await run(.say(words("text")))
        case "ring": return await run(.ring((args["on"] as? Bool) ?? true))
        case "open_url":
            guard let s = str("url"), let u = Self.validated(s) else { return ActionResult(ok: false, text: "URL not allowed.") }
            // A link to a number is a call: it needs that switch too.
            if u.scheme?.lowercased() == "tel", !allowed.contains("dial") {
                return ActionResult(ok: false, text: "Switched off on this phone: dial")
            }
            return await run(.openURL(u))
        case "torch": return await run(.torch((args["on"] as? Bool) ?? true))
        case "clip_set": return await run(.clipSet(str("text") ?? ""))
        case "clip_get": return await run(.clipGet)
        case "battery": return battery()
        case "timer":
            guard let s = int("seconds"), (1...86_400).contains(s) else { return ActionResult(ok: false, text: "Bad seconds.") }
            return await run(.timer(seconds: s, label: words("label")))
        case "alarm":
            guard let h = int("hour"), let m = int("minute"), (0...23).contains(h), (0...59).contains(m) else {
                return ActionResult(ok: false, text: "Bad time.")
            }
            return await run(.alarm(hour: h, minute: m, label: words("label")))
        case "dial": return await run(.dial(str("number") ?? ""))
        default: return ActionResult(ok: false, text: "Not supported.")
        }
    }

    /// http, https, tel, mailto, geo only. `geo:` becomes an Apple Maps link.
    nonisolated static func validated(_ s: String) -> URL? {
        guard s.count <= 2000, let u = URL(string: s.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = u.scheme?.lowercased(), allowedURLSchemes.contains(scheme) else { return nil }
        if scheme == "geo" {
            let body = String(u.absoluteString.dropFirst(4))
            guard let r = body.range(of: "^-?\\d+(\\.\\d+)?,-?\\d+(\\.\\d+)?", options: .regularExpression) else { return nil }
            // Only an altitude or parameters may follow the two coordinates.
            guard r.upperBound == body.endIndex || ",;?".contains(body[r.upperBound]) else { return nil }
            let at = String(body[r])
            // "geo:0,0?q=Connaught%20Place" names a place instead of a point.
            let place = body[r.upperBound...].firstIndex(of: "?").flatMap { mark in
                URLComponents(string: "https://maps.apple.com/\(body[mark...])")?.queryItems?.first { $0.name == "q" }?.value
            }
            guard let place, !place.isEmpty else { return URL(string: "https://maps.apple.com/?ll=\(at)") }
            let nowhere = at.split(separator: ",").allSatisfy { Double($0) == 0 }
            var maps = URLComponents(string: "https://maps.apple.com/")
            maps?.queryItems = (nowhere ? [] : [URLQueryItem(name: "ll", value: at)]) + [URLQueryItem(name: "q", value: place)]
            return maps?.url
        }
        if (scheme == "http" || scheme == "https") && (u.host ?? "").isEmpty { return nil }
        return u
    }

    /// Text from the PC is not handed to other devices (Universal Clipboard) and does not linger.
    static func copyFromPC(_ text: String) {
        UIPasteboard.general.setItems([[UTType.plainText.identifier: text]],
                                      options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(600)])
    }

    // MARK: pieces

    private func open(_ u: URL) async -> ActionResult {
        guard isActive else { return ActionResult(ok: false, text: "KRATOS must be in front to open links.") }
        let ok = await UIApplication.shared.open(u)
        return ActionResult(ok: ok, text: ok ? "Opened." : "Could not open that.")
    }

    private func openApp(_ name: String) async -> ActionResult {
        if name == "settings", let u = URL(string: UIApplication.openSettingsURLString) { return await open(u) }
        guard let s = IntentParser.apps[name], let u = URL(string: s) else {
            return ActionResult(ok: false, text: "I don't know an app called \(name).")
        }
        guard isActive else { return ActionResult(ok: false, text: "KRATOS must be in front to open apps.") }
        if !UIApplication.shared.canOpenURL(u) { return ActionResult(ok: false, text: "\(name.capitalized) is not installed.") }
        let ok = await UIApplication.shared.open(u)
        return ActionResult(ok: ok, text: ok ? "Opening \(name.capitalized)." : "Could not open \(name).")
    }

    private func schedule(title: String, body: String, after seconds: TimeInterval, category: String) async -> Bool {
        await add(title: title, body: body, category: category,
                  trigger: UNTimeIntervalNotificationTrigger(timeInterval: max(1, seconds), repeats: false))
    }

    private func add(title: String, body: String, category: String = Notifier.reminder, trigger: UNNotificationTrigger) async -> Bool {
        let center = UNUserNotificationCenter.current()
        let granted = (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
        guard granted else { return false }
        let c = UNMutableNotificationContent()
        c.title = title
        c.body = body
        c.sound = .default
        c.categoryIdentifier = category
        do {
            try await center.add(UNNotificationRequest(identifier: UUID().uuidString, content: c, trigger: trigger))
            return true
        } catch { return false }
    }

    private func timer(seconds: Int, label: String) async -> ActionResult {
        let what = label.isEmpty ? "Timer" : label
        let ok = await add(title: what, body: "Time is up.", trigger: UNTimeIntervalNotificationTrigger(timeInterval: TimeInterval(max(1, seconds)), repeats: false))
        guard ok else { return ActionResult(ok: false, text: "Allow notifications for KRATOS to set timers.") }
        return ActionResult(ok: true, text: "Timer set for \(Self.pretty(seconds)). You will get a notification, not a Clock timer.")
    }

    private func alarm(hour: Int, minute: Int, label: String) async -> ActionResult {
        var dc = DateComponents()
        dc.hour = hour
        dc.minute = minute
        let ok = await add(title: label.isEmpty ? "Alarm" : label, body: String(format: "%02d:%02d", hour, minute),
                           trigger: UNCalendarNotificationTrigger(dateMatching: dc, repeats: false))
        guard ok else { return ActionResult(ok: false, text: "Allow notifications for KRATOS to set alarms.") }
        return ActionResult(ok: true, text: String(format: "Alarm set for %02d:%02d as a notification. iPhone apps cannot add Clock alarms.", hour, minute))
    }

    nonisolated static func pretty(_ s: Int) -> String {
        if s >= 3600 && s % 3600 == 0 { return "\(s / 3600) h" }
        if s >= 60 && s % 60 == 0 { return "\(s / 60) min" }
        if s >= 60 { return "\(s / 60) min \(s % 60) s" }
        return "\(s) s"
    }

    private func torch(_ on: Bool) -> ActionResult {
        guard isActive else { return ActionResult(ok: false, text: "KRATOS must be in front to use the torch.") }
        guard let d = AVCaptureDevice.default(for: .video), d.hasTorch else { return ActionResult(ok: false, text: "No torch on this device.") }
        do {
            try d.lockForConfiguration()
            defer { d.unlockForConfiguration() }
            if on { try d.setTorchModeOn(level: 1.0) } else { d.torchMode = .off }
            return ActionResult(ok: true, text: on ? "Torch on." : "Torch off.")
        } catch { return ActionResult(ok: false, text: "Torch failed.") }
    }

    private func battery() -> ActionResult {
        UIDevice.current.isBatteryMonitoringEnabled = true
        let l = UIDevice.current.batteryLevel
        let charging = UIDevice.current.batteryState == .charging || UIDevice.current.batteryState == .full
        guard l >= 0 else { return ActionResult(ok: false, text: "Battery level unavailable.") }
        let pct = Int((l * 100).rounded())
        return ActionResult(ok: true, text: "Battery \(pct)%\(charging ? ", charging" : "").", data: ["level": pct, "charging": charging])
    }

    private func brightness(_ pct: Int) -> ActionResult {
        guard isActive else { return ActionResult(ok: false, text: "KRATOS must be in front to change brightness.") }
        guard let s = (UIApplication.shared.connectedScenes.first as? UIWindowScene)?.screen else {
            return ActionResult(ok: false, text: "No screen.")
        }
        let level = min(100, max(0, pct))
        s.brightness = CGFloat(level) / 100
        return ActionResult(ok: true, text: "Brightness \(level)%.")
    }

    private func ring(_ on: Bool) -> ActionResult {
        stopRinging()
        guard on else { return ActionResult(ok: true, text: "Ringing stopped.") }
        guard isActive else { return ActionResult(ok: false, text: "The phone can only ring while KRATOS is open.") }
        ringing = true
        ringsLeft = 30
        ringOnce()
        ringTimer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.ringOnce() }
        }
        return ActionResult(ok: true, text: "Ringing while the app is open.")
    }

    /// Gives up after a minute so a lost PC cannot leave the phone ringing.
    private func ringOnce() {
        guard ringsLeft > 0 else { return stopRinging() }
        ringsLeft -= 1
        AudioServicesPlayAlertSound(SystemSoundID(1005))
        AudioServicesPlaySystemSound(kSystemSoundID_Vibrate)
    }

    func stopRinging() {
        ringTimer?.invalidate()
        ringTimer = nil
        ringing = false
    }
}
