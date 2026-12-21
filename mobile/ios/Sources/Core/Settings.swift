import Foundation
import Observation
import SwiftUI

enum Accent: String, CaseIterable, Identifiable {
    case cyan, mint, amber, violet, rose, white
    var id: String { rawValue }
    var title: String { rawValue.capitalized }
    var color: Color {
        switch self {
        case .cyan: return Color(red: 0.22, green: 0.85, blue: 1.0)
        case .mint: return Color(red: 0.30, green: 0.95, blue: 0.62)
        case .amber: return Color(red: 1.0, green: 0.72, blue: 0.22)
        case .violet: return Color(red: 0.62, green: 0.50, blue: 1.0)
        case .rose: return Color(red: 1.0, green: 0.36, blue: 0.52)
        case .white: return Color(white: 0.92)
        }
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
        case .system: return Locale.current.identifier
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
    var allowedOps: Set<String> { didSet { d.set(Array(allowedOps).sorted(), forKey: "ops") } }
    private(set) var hasGeminiKey: Bool

    init(defaults: UserDefaults = .standard, store: SecretStore) {
        d = defaults
        self.store = store
        accent = Accent(rawValue: defaults.string(forKey: "accent") ?? "") ?? .cyan
        spoken = defaults.object(forKey: "spoken") as? Bool ?? true
        language = AppLanguage(rawValue: defaults.string(forKey: "language") ?? "") ?? .system
        allowedOps = Set((defaults.array(forKey: "ops") as? [String]) ?? DeviceActions.supportedOps)
        hasGeminiKey = store.get(Self.keyAccount) != nil
    }

    var geminiKey: String? {
        store.get(Self.keyAccount).flatMap { String(data: $0, encoding: .utf8) }
    }

    func setGeminiKey(_ k: String) {
        let t = k.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.isEmpty {
            store.delete(Self.keyAccount)
            hasGeminiKey = false
        } else {
            store.set(Data(t.utf8), for: Self.keyAccount)
            hasGeminiKey = true
        }
    }

    func isAllowed(_ op: String) -> Bool { allowedOps.contains(op) }
    func setAllowed(_ op: String, _ on: Bool) {
        if on { allowedOps.insert(op) } else { allowedOps.remove(op) }
    }
}
