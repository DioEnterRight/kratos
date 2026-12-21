import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @State private var key = ""
    @State private var editingKey = false

    private let opTitles: [String: String] = [
        "notify": "Show notifications", "say": "Speak text", "ring": "Ring (app open)", "open_url": "Open links (app in front)",
        "torch": "Torch (app in front)", "clip_set": "Set clipboard (app in front)", "clip_get": "Read clipboard (app in front)",
        "battery": "Report battery", "timer": "Timers (as notifications)", "alarm": "Alarms (as notifications)",
        "dial": "Open the call sheet",
    ]

    var body: some View {
        @Bindable var s = model.settings
        NavigationStack {
            Form {
                Section {
                    if editingKey || !s.hasGeminiKey {
                        SecureField("Paste your Gemini API key", text: $key)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                        Button("Save key") {
                            s.setGeminiKey(key)
                            key = ""
                            editingKey = false
                        }
                        .disabled(key.trimmingCharacters(in: .whitespaces).isEmpty)
                    } else {
                        Label("Key saved in the Keychain", systemImage: "checkmark.seal.fill")
                        Button("Replace key") { editingKey = true }
                        Button("Remove key", role: .destructive) { s.setGeminiKey("") }
                    }
                } header: { Text("Gemini (optional)") } footer: {
                    Text("Without a key KRATOS still handles timers, torch, battery, calls, apps and sites offline. The key stays on this device and is sent only to Google.")
                }

                Section("Look and voice") {
                    Picker("Accent", selection: $s.accent) {
                        ForEach(Accent.allCases) { a in
                            Label { Text(a.title) } icon: { Image(systemName: "circle.fill").foregroundStyle(a.color) }.tag(a)
                        }
                    }
                    Toggle("Spoken replies", isOn: $s.spoken)
                    Picker("Language", selection: $s.language) {
                        ForEach(AppLanguage.allCases) { Text($0.title).tag($0) }
                    }
                }

                Section {
                    if let pc = model.link.pc {
                        LabeledContent("Paired with", value: pc.name)
                        Button("Pair another PC") { model.showPair = true }
                        Button("Unpair", role: .destructive) { model.link.unpair() }
                    } else {
                        Button("Pair a PC") { model.showPair = true }
                    }
                } header: { Text("PC link") } footer: {
                    Text("iOS suspends the link while KRATOS is in the background. It reconnects when you open the app.")
                }

                Section {
                    ForEach(DeviceActions.supportedOps, id: \.self) { op in
                        Toggle(opTitles[op] ?? op, isOn: Binding(get: { s.isAllowed(op) }, set: { s.setAllowed(op, $0) }))
                    }
                } header: { Text("What the PC may do here") } footer: {
                    Text("The PC can never run code, shell commands or other apps on this phone. Opening apps and volume are not available on iPhone.")
                }

                Section("About") {
                    LabeledContent("Version", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0")
                }
            }
            .scrollContentBackground(.hidden)
            .background(Color.black)
            .navigationTitle("Settings")
        }
    }
}
