import Foundation
import Network
import Observation
import SwiftUI
import UIKit
import UserNotifications

enum AppTab: Hashable { case home, pc, settings }

@MainActor @Observable
final class AppModel {
    let settings: Settings
    let link: LinkManager
    let actions = DeviceActions()
    let voice = VoiceService()
    let assistant: Assistant
    let demo: Bool
    let frozenOrb: Bool

    var tab: AppTab = .home
    var showPair = false

    @ObservationIgnored private let monitor = NWPathMonitor()
    @ObservationIgnored private var sawPath = false
    @ObservationIgnored private var lastPath: String?
    @ObservationIgnored private var started = false
    @ObservationIgnored private var pause: Task<Void, Never>?
    @ObservationIgnored private var background = UIBackgroundTaskIdentifier.invalid

    init(arguments: [String] = ProcessInfo.processInfo.arguments) {
        demo = arguments.contains("-demo")
        frozenOrb = arguments.contains("-frozenOrb")
        let store: SecretStore = demo ? MemoryStore() : KeychainStore()
        let defaults = demo ? (UserDefaults(suiteName: "kratos.demo") ?? .standard) : .standard
        let s = Settings(defaults: defaults, store: store)
        let l = LinkManager(store: store)
        settings = s
        link = l
        assistant = Assistant(settings: s, link: l, actions: actions)
        l.capabilities = { [weak s] in
            guard let s else { return [] }
            return DeviceActions.supportedOps.filter { s.isAllowed($0) }
        }
        l.onDo = { [weak self] op, args in
            guard let self else { return ActionResult(ok: false, text: "unavailable") }
            return await self.actions.runDo(op: op, args: args, allowed: self.settings.allowedOps)
        }
        l.onEvent = { [weak s] e in
            guard s?.isAllowed("notify") == true else { return }
            Notifier.show(title: e.title, body: e.text)
        }
        actions.speak = { [weak self] t in
            guard let self else { return }
            self.voice.speak(t, language: self.settings.language)
        }
        assistant.speak = actions.speak
        // Screenshot mode: -demo (linked PC with a transcript), plus -unlinked or -pairDemo.
        if demo, !arguments.contains("-unlinked") { seedDemo() }
        if demo, arguments.contains("-pairDemo") {
            link.pendingPairing = PairingLink(id: "p-demo", key: Data(count: 32), port: 47815,
                                              hosts: ["192.168.1.20", "desktop.local"], name: "DESKTOP-KRATOS")
            showPair = true
        }
        if demo, arguments.contains("-scanDemo") { showPair = true }
    }

    func start() {
        guard !started else { return }
        started = true
        UNUserNotificationCenter.current().delegate = NotificationDelegate.shared
        Notifier.register()
        guard !demo else { return }
        link.start()
        monitor.pathUpdateHandler = { [weak self] path in
            let up = path.status == .satisfied
            let signature = (path.availableInterfaces.map(\.name) + path.gateways.map { "\($0)" }).joined(separator: ",")
            Task { @MainActor in self?.network(up ? signature : nil) }
        }
        monitor.start(queue: DispatchQueue(label: "kratos.path"))
    }

    private func network(_ signature: String?) {
        defer { lastPath = signature; sawPath = true }
        // The first report describes the network we started on.
        guard sawPath, let signature, signature != lastPath else { return }
        link.nudge(force: true)
    }

    /// iOS suspends the app in the background, so the link is closed there and reopened on return.
    /// A short grace keeps it up while KRATOS opens another app or a call sheet.
    func sceneChanged(_ phase: ScenePhase) {
        switch phase {
        case .active:
            pause?.cancel()
            pause = nil
            endBackground()
            if started { link.nudge() }
        case .background:
            voice.abort()
            actions.stopRinging()
            endBackground()
            background = UIApplication.shared.beginBackgroundTask(withName: "kratos.link") { [weak self] in
                MainActor.assumeIsolated {
                    self?.link.stop()
                    self?.endBackground()
                }
            }
            pause = Task { [weak self] in
                try? await Task.sleep(nanoseconds: 5_000_000_000)
                guard !Task.isCancelled else { return }
                self?.link.stop()
                self?.endBackground()
            }
        default:
            break
        }
    }

    private func endBackground() {
        guard background != .invalid else { return }
        UIApplication.shared.endBackgroundTask(background)
        background = .invalid
    }

    func handle(url: URL) {
        if let p = PairingLink.parse(url.absoluteString) {
            link.pendingPairing = p
            showPair = true
        }
    }

    func handle(pasted: String) -> Bool {
        guard let p = PairingLink.parse(pasted) else { return false }
        link.pendingPairing = p
        return true
    }

    private func seedDemo() {
        settings.accent = .cyan
        var st = PCState()
        st.name = "DESKTOP-KRATOS"
        st.mode = "thinking"
        st.brain = "gemini-flash"
        st.cpu = 23
        st.ram = 51
        st.pending = "Delete 3 files from Downloads"
        st.screen = true
        link.seedDemo(PairedPC(deviceId: "d-demo", key: "", hosts: ["192.168.1.20"], port: 47815, name: "DESKTOP-KRATOS"), state: st)
        link.events = [PCEvent(kind: "info", title: "Download finished", text: "The installer is in Downloads.")]
        assistant.messages = [
            ChatMessage(role: .user, text: "timer 10 minutes"),
            ChatMessage(role: .assistant, text: "Timer set for 10 min. You will get a notification, not a Clock timer."),
            ChatMessage(role: .user, text: "battery kitni hai"),
            ChatMessage(role: .assistant, text: "Battery 82%, charging."),
        ]
        assistant.pcReply = ChatMessage(role: .assistant, text: "Opened Chrome and searched “gold price today”.", target: .pc)
    }
}
