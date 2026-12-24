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
    private(set) var pairBusy = false
    private(set) var pairError: String?
    /// Why a link from another app started no pairing. Shown where the code is scanned.
    private(set) var linkProblem: String?

    @ObservationIgnored private var pairTask: Task<Void, Never>?
    @ObservationIgnored private let monitor = NWPathMonitor()
    @ObservationIgnored private var sawPath = false
    @ObservationIgnored private var lastPath: String?
    @ObservationIgnored private var started = false
    @ObservationIgnored private var pause: Task<Void, Never>?
    @ObservationIgnored private var background = UIBackgroundTaskIdentifier.invalid

    init(arguments: [String] = ProcessInfo.processInfo.arguments) {
        #if DEBUG
        demo = arguments.contains("-demo")
        frozenOrb = arguments.contains("-frozenOrb")
        #else
        demo = false
        frozenOrb = false
        #endif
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
        s.onAllowedOps = { [weak l] in l?.abilitiesChanged() }
        l.onPaired = { [weak s] in s?.forgetOptIns() }
        l.onDo = { [weak self] op, args in
            guard let self else { return ActionResult(ok: false, text: "unavailable") }
            return await self.actions.runDo(op: op, args: args, allowed: self.settings.allowedOps)
        }
        l.onEvent = { [weak s] e in
            guard s?.isAllowed("notify") == true else { return }
            Notifier.show(title: e.title, body: e.text)
        }
        actions.speak = { [weak self] t in
            guard let self else { return false }
            return self.voice.speak(t, language: self.settings.language)
        }
        assistant.speak = { [weak self] t in _ = self?.actions.speak(t) }
        assistant.hush = { [weak self] in self?.voice.stopSpeaking() }
        #if DEBUG
        if demo { seed(arguments) }
        #endif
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
            // Nothing from the PC's screen is kept once KRATOS leaves this one.
            if !demo { link.forgetPicture() }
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

    // MARK: pairing

    func handle(url: URL) {
        if !handle(pasted: url.absoluteString) {
            // A broken link must not disturb a pairing the user is looking at.
            guard link.pendingPairing == nil else { return }
            linkProblem = "That is not a KRATOS pairing code."
        }
        showPair = true
    }

    /// Only offers the pairing. Nothing happens until the user confirms it.
    func handle(pasted: String) -> Bool {
        guard let p = PairingLink.parse(pasted) else { return false }
        endPairing()
        link.pendingPairing = p
        return true
    }

    func pair(_ l: PairingLink) {
        endPairing()
        pairBusy = true
        pairTask = Task { [weak self] in
            guard let self else { return }
            let haptic = UINotificationFeedbackGenerator()
            var failure: String?
            do {
                try await link.pair(l)
            } catch let e as LinkError where e != .timeout && e != .closed {
                failure = e.errorDescription
            } catch {
                failure = "Could not reach the PC. Check both are on the same Wi-Fi, KRATOS may use the local network, and the code is still showing."
            }
            guard !Task.isCancelled else { return }
            pairBusy = false
            pairError = failure
            haptic.notificationOccurred(failure == nil ? .success : .error)
            if failure == nil {
                showPair = false
                tab = .pc
            }
        }
    }

    /// Cancel takes effect at once, not when the sheet has finished closing.
    func cancelPairing() {
        endPairing()
        showPair = false
    }

    /// The sheet is gone, however it was closed.
    func pairingClosed() {
        endPairing()
        link.pendingPairing = nil
    }

    private func endPairing() {
        pairTask?.cancel()
        pairTask = nil
        pairBusy = false
        pairError = nil
        linkProblem = nil
    }

    // MARK: state

    /// What the core on Home shows: this iPhone, or the PC while questions go there.
    var phase: OrbPhase {
        if voice.listening { return .listening }
        let pc = link.status == .connected ? link.state : nil
        if assistant.busy { return assistant.waitsForPC && pc?.mode == "executing" ? .working : .thinking }
        if voice.speaking { return .speaking }
        if link.pc != nil, assistant.target == .pc {
            guard let pc else { return .offline }
            if pc.halted { return .stopped }
            switch pc.mode {
            case "thinking": return .thinking
            case "executing": return .working
            case "speaking": return .speaking
            case "halted": return .stopped
            default: break
            }
        }
        return assistant.stopped ? .stopped : .idle
    }
}
