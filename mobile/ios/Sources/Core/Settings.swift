import Foundation
import Observation
import SwiftUI

enum Accent: String, CaseIterable, Identifiable {
    // Red, green and amber are left out: they mean danger, success and attention.
    case cyan, violet, blue, rose, white
    var id: String { rawValue }
    var title: String { rawValue.capitalized }
    var color: Color {
        switch self {
        case .cyan: return Color(hex: 0x00E5FF)
        case .violet: return Color(hex: 0xA66BFF)
        case .blue: return Color(hex: 0x4D8DFF)
        case .rose: return Color(hex: 0xFF5C8A)
        case .white: return Color(hex: 0xE8EEF5)
        }
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(red: Double(hex >> 16 & 0xFF) / 255, green: Double(hex >> 8 & 0xFF) / 255, blue: Double(hex & 0xFF) / 255)
    }
}

enum AppLanguage: String, CaseIterable, Identifiable {
    case system, english, hindi
    var id: String { rawValue }
    var title: String {
        switch self {
        case .system: return "System"
        case .english: return "English"
        case .hindi: return "हिन्दी"
        }
    }
    var localeID: String {
        switch self {
        // Locale.current is the language of the app, which has no Hindi of its own: this is what the user reads.
        case .system: return Locale.preferredLanguages.first ?? Locale.current.identifier
        case .english: return "en-US"
        case .hindi: return "hi-IN"
        }
    }
}

@MainActor @Observable
final class Settings {
    @ObservationIgnored private let d: UserDefaults
    @ObservationIgnored private let store: SecretStore
    private static let keyAccount = "gemini"

    var accent: Accent { didSet { d.set(accent.rawValue, forKey: "accent") } }
    var spoken: Bool { didSet { d.set(spoken, forKey: "spoken") } }
    var language: AppLanguage { didSet { d.set(language.rawValue, forKey: "language") } }
    var allowedOps: Set<String> {
        didSet {
            d.set(Array(allowedOps).sorted(), forKey: "ops")
            onAllowedOps?()
        }
    }
    /// The PC works from the list it was given, so it has to hear about a change.
    @ObservationIgnored var onAllowedOps: (() -> Void)?
    private(set) var hasGeminiKey: Bool

    init(defaults: UserDefaults = .standard, store: SecretStore) {
        d = defaults
        self.store = store
        accent = Accent(rawValue: defaults.string(forKey: "accent") ?? "") ?? .cyan
        spoken = defaults.object(forKey: "spoken") as? Bool ?? true
        language = AppLanguage(rawValue: defaults.string(forKey: "language") ?? "") ?? .system
        allowedOps = Set((defaults.array(forKey: "ops") as? [String]) ?? DeviceActions.defaultOps)
        hasGeminiKey = store.get(Self.keyAccount) != nil
    }

    var geminiKey: String? {
        store.get(Self.keyAccount).flatMap { String(data: $0, encoding: .utf8) }
    }

    /// False when it could not be saved. A key that was there before is then still in use.
    @discardableResult func setGeminiKey(_ k: String) -> Bool {
        let t = k.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.isEmpty {
            store.delete(Self.keyAccount)
            hasGeminiKey = false
            return true
        }
        let saved = store.set(Data(t.utf8), for: Self.keyAccount)
        hasGeminiKey = store.get(Self.keyAccount) != nil
        return saved
    }

    func isAllowed(_ op: String) -> Bool { allowedOps.contains(op) }
    func setAllowed(_ op: String, _ on: Bool) {
        if on { allowedOps.insert(op) } else { allowedOps.remove(op) }
    }

    /// Links and the clipboard were allowed for one PC, and pairing says that they start switched off.
    func forgetOptIns() { allowedOps.formIntersection(DeviceActions.defaultOps) }
}
