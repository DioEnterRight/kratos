import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @State private var key = ""
    @State private var editingKey = false
    @State private var keyFailed = false
    @State private var confirmUnpair = false

    private let opTitles: [String: String] = [
        "notify": "Show notifications", "say": "Speak text", "ring": "Ring this iPhone", "open_url": "Open links",
        "torch": "Use the torch", "clip_set": "Write the clipboard", "clip_get": "Read the clipboard",
        "battery": "Read the battery level", "timer": "Set timers", "alarm": "Set alarms",
        "dial": "Open a call, never dial",
    ]

    var body: some View {
        @Bindable var s = model.settings
        NavigationStack {
            Form {
                Section {
                    if editingKey || !s.hasGeminiKey {
                        SecureField("Paste your API key", text: $key)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                        Button("Save key") {
                            s.setGeminiKey(key)
                            keyFailed = !s.hasGeminiKey
                            key = ""
                            editingKey = false
                        }
                        .disabled(key.trimmingCharacters(in: .whitespaces).isEmpty)
                        if let url = URL(string: "https://aistudio.google.com/apikey") {
                            Link("Get a key from Google", destination: url)
                        }
                        if keyFailed { Text("The key could not be saved.").foregroundStyle(.orange) }
                    } else {
                        Label("Key saved", systemImage: "checkmark.circle.fill")
                        Button("Replace key") { editingKey = true }
                        Button("Remove key", role: .destructive) { s.setGeminiKey("") }
                    }
                } header: {
                    Text("Gemini, optional")
                } footer: {
                    Text("Adds open questions and conversation. Without it, timers, the torch, battery, calls, apps and sites still work. The key stays in this iPhone's Keychain and is sent only to Google.")
                }

                Section("Appearance and voice") {
                    accentRow(selection: $s.accent)
                    Toggle("Spoken replies", isOn: $s.spoken)
                    Picker("Language", selection: $s.language) {
                        ForEach(AppLanguage.allCases) { Text($0.title).tag($0) }
                    }
                }

                Section {
                    if let pc = model.link.pc {
                        LabeledContent("Paired with", value: pc.name)
                        Button("Pair another PC") { model.showPair = true }
                        Button("Unpair", role: .destructive) { confirmUnpair = true }
                            .confirmationDialog("Unpair \(pc.name)?", isPresented: $confirmUnpair, titleVisibility: .visible) {
                                Button("Unpair", role: .destructive) { model.link.unpair() }
                            } message: {
                                Text("You can pair again from the PC at any time.")
                            }
                    } else {
                        Button("Pair a PC") { model.showPair = true }
                    }
                } header: {
                    Text("PC link")
                } footer: {
                    Text("iPhone pauses the link while KRATOS is in the background. It reconnects when you come back.")
                }

                Section {
                    ForEach(DeviceActions.supportedOps, id: \.self) { op in
                        Toggle(opTitles[op] ?? op, isOn: Binding(get: { s.isAllowed(op) }, set: { s.setAllowed(op, $0) }))
                    }
                } header: {
                    Text("What the PC may do here")
                } footer: {
                    Text("Links, the torch, ringing and the clipboard work only while KRATOS is open. Timers and alarms arrive as notifications. The PC can never run code on this iPhone.")
                }

                Section {
                    LabeledContent("Version", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0")
                } header: {
                    Text("About")
                } footer: {
                    Text("No account and no analytics.")
                }
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background.ignoresSafeArea())
            .scrollDismissesKeyboard(.interactively)
            .navigationTitle("Settings")
            .toolbarBackground(Theme.background, for: .navigationBar)
        }
    }

    private func accentRow(selection: Binding<Accent>) -> some View {
        HStack(spacing: 0) {
            ForEach(Accent.allCases) { accent in
                let on = selection.wrappedValue == accent
                Button {
                    selection.wrappedValue = accent
                } label: {
                    Circle()
                        .fill(accent.color)
                        .frame(width: 28, height: 28)
                        .padding(4)
                        .overlay(Circle().strokeBorder(Color.primary, lineWidth: 2).opacity(on ? 1 : 0))
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(accent.title) accent")
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .sensoryFeedback(.selection, trigger: selection.wrappedValue)
    }
}
