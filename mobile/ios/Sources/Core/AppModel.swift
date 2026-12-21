import Foundation
import UserNotifications
import Network
import Observation
import SwiftUI
import UIKit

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
    @ObservationIgnored private var lastPath: NWPath.Status?
    @ObservationIgnored private var started = false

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
        l.onEvent = { e in Notifier.show(title: e.title, body: e.text) }
        actions.speak = { [weak self] t in
            guard let self else { return }
            self.voice.speak(t, language: self.settings.language)
        }
        assistant.speak = actions.speak
        if demo { seedDemo() }
    }

    func start() {
        guard !started else { return }
        started = true
        UNUserNotificationCenterSetup.install()
        guard !demo else { return }
        link.start()
        monitor.pathUpdateHandler = { [weak self] path in
            Task { @MainActor in
                guard let self else { return }
                if self.lastPath != path.status, path.status == .satisfied { self.link.nudge() }
                self.lastPath = path.status
            }
        }
        monitor.start(queue: DispatchQueue(label: "kratos.path"))
    }

    func sceneBecameActive() { if started { link.nudge() } }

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
        link.seedDemo(PairedPC(deviceId: "d-demo", key: "", hosts: ["192.168.1.20"], port: 47815, name: "DESKTOP-KRATOS"),
                      state: {
            var st = PCState()
            st.name = "DESKTOP-KRATOS"
            st.mode = "thinking"
            st.brain = "gemini-flash"
            st.cpu = 23
            st.ram = 51
            st.pending = "Send the file report.pdf to Rahul"
            st.screen = true
            return st
        }())
        assistant.messages = [
            ChatMessage(role: .user, text: "timer 10 minutes"),
            ChatMessage(role: .assistant, text: "Timer set for 10 min. You will get a notification (not a Clock timer)."),
            ChatMessage(role: .user, text: "battery kitni hai"),
            ChatMessage(role: .assistant, text: "Battery 82%, charging."),
        ]
        assistant.pcReply = ChatMessage(role: .assistant, text: "Opened Chrome and searched “gold price today”.", target: .pc)
    }
}

enum UNUserNotificationCenterSetup {
    static func install() {
        UNUserNotificationCenter.current().delegate = NotificationDelegate.shared
    }
}
