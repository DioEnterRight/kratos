import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @State private var key = ""
    @State private var editingKey = false
    @State private var keyFailed = false
    @State private var confirmUnpair = false
    @State private var path: [Page] = []

    private enum Page: Hashable { case permissions }

    private var accent: Color { model.settings.accent.color }

    var body: some View {
        @Bindable var s = model.settings
        NavigationStack(path: $path) {
            Form {
                pcSection

                Section {
                    Toggle("Read replies aloud", isOn: $s.spoken)
                    Picker("Language you speak", selection: $s.language) {
                        ForEach(AppLanguage.allCases) { Text($0.title).tag($0) }
                    }
                } header: { header("Voice and language") }
                .listRowBackground(Theme.surface)

                Section {
                    AccentRow(selection: $s.accent)
                } header: { header("Appearance") }
                .listRowBackground(Theme.surface)

                // These switches bind the PC, not what is asked on this iPhone.
                if model.link.pc != nil {
                    Section {
                        NavigationLink(value: Page.permissions) {
                            LabeledContent("Allowed", value: "\(s.allowedOps.count) of \(DeviceActions.supportedOps.count)")
                        }
                        .accessibilityIdentifier("permissions")
                    } header: { header("What your PC may do here") }
                    .listRowBackground(Theme.surface)
                }

                keySection

                Section {
                    LabeledContent("Version", value: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0")
                } header: { header("About") } footer: {
                    Text("Phone commands run on this iPhone. No account, no analytics.")
                }
                .listRowBackground(Theme.surface)
            }
            .scrollContentBackground(.hidden)
            .background(Theme.background.ignoresSafeArea())
            .scrollDismissesKeyboard(.interactively)
            .contentMargins(.bottom, 28, for: .scrollContent)
            .fadedEdges()
            .navigationTitle("Settings")
            .navigationDestination(for: Page.self) { _ in PermissionsView() }
        }
        .tint(accent)
        #if DEBUG
        .onAppear {
            if model.demoScene == .permissions, path.isEmpty { path = [.permissions] }
            if model.demoScene == .unpair { confirmUnpair = true }
        }
        #endif
    }

    private func header(_ text: String) -> some View {
        Text(text).textCase(nil).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
    }

    private var pcSection: some View {
        Section {
            if let pc = model.link.pc {
                VStack(alignment: .leading, spacing: 4) {
                    Text(pc.name).font(.body.weight(.semibold))
                    Text(linkLine).font(.subheadline).foregroundStyle(.secondary)
                }
                .padding(.vertical, 4)
                .accessibilityElement(children: .combine)
                Button("Pair a different PC") { model.showPair = true }.foregroundStyle(accent)
                Button("Unpair", role: .destructive) { confirmUnpair = true }
                    .foregroundStyle(Theme.danger)
                    .confirmationDialog("Unpair \(pc.name)?", isPresented: $confirmUnpair, titleVisibility: .visible) {
                        Button("Unpair", role: .destructive) { model.link.unpair() }
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text("This iPhone and the PC stop reaching each other. You can pair again at any time.")
                    }
            } else {
                Text("Pair it to ask your PC from here, see its screen and share the clipboard.")
                    .font(.subheadline).foregroundStyle(.secondary)
                Button("Pair a PC") { model.showPair = true }.foregroundStyle(accent)
            }
        } header: { header("Your PC") }
        .listRowBackground(Theme.surface)
    }

    private var linkLine: String {
        switch model.link.status {
        case .connected: return "Linked"
        case .connecting: return "Connecting"
        case .offline(let why): return why
        case .unpaired: return "Not paired"
        }
    }

    private var keySection: some View {
        let s = model.settings
        let blank = key.trimmingCharacters(in: .whitespaces).isEmpty
        return Section {
            if editingKey || !s.hasGeminiKey {
                SecureField("API key", text: $key, prompt: Text("Paste your API key").foregroundStyle(Theme.placeholder))
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                Button("Save key") {
                    keyFailed = !s.setGeminiKey(key)
                    key = ""
                    editingKey = false
                }
                .buttonStyle(RowButtonStyle(color: accent))
                .disabled(blank)
                if let url = URL(string: "https://aistudio.google.com/apikey") {
                    Link("Get a key from Google", destination: url).foregroundStyle(accent)
                }
            } else {
                Label { Text("Key saved") } icon: { Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.success) }
                Button("Replace key") { editingKey = true }.foregroundStyle(accent)
                Button("Remove key", role: .destructive) {
                    s.setGeminiKey("")
                    keyFailed = false
                }
                .foregroundStyle(Theme.danger)
            }
            if keyFailed {
                Text(s.hasGeminiKey ? "The new key could not be saved. The old one is still in use." : "The key could not be saved.")
                    .foregroundStyle(Theme.attention)
            }
        } header: { header("Gemini key (optional)") } footer: {
            Text("For open questions and shared text. The key stays in this iPhone's Keychain and is sent only to Google.")
        }
        .listRowBackground(Theme.surface)
    }
}

/// What a paired PC may ask of this iPhone, each with its own switch.
struct PermissionsView: View {
    @Environment(AppModel.self) private var model

    private static let groups: [(title: String, ops: [(id: String, name: String)])] = [
        ("Tell you something", [("notify", "Show notifications"), ("say", "Read messages aloud"), ("ring", "Ring this iPhone"),
                                ("timer", "Set timers"), ("alarm", "Set alarms")]),
        ("Use this iPhone", [("torch", "Use the torch"), ("battery", "Read the battery level"), ("dial", "Start calls (you press Call)")]),
        ("Share with your PC", [("open_url", "Open links"), ("clip_set", "Write the clipboard"), ("clip_get", "Read the clipboard")]),
    ]
    static let listed = groups.flatMap { $0.ops.map(\.id) }

    var body: some View {
        let s = model.settings
        Form {
            ForEach(Self.groups, id: \.title) { group in
                Section {
                    ForEach(group.ops, id: \.id) { op in
                        Toggle(op.name, isOn: Binding(get: { s.isAllowed(op.id) }, set: { s.setAllowed(op.id, $0) }))
                    }
                } header: {
                    Text(group.title).textCase(nil).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                } footer: {
                    if group.ops.contains(where: { $0.id == "clip_get" }) {
                        Text("These start switched off. Your PC can only ask while KRATOS is open here, and it can never run code on this iPhone.")
                    }
                }
                .listRowBackground(Theme.surface)
            }
        }
        .scrollContentBackground(.hidden)
        .background(Theme.background.ignoresSafeArea())
        .contentMargins(.bottom, 28, for: .scrollContent)
        .fadedEdges()
        .navigationTitle("What your PC may do here")
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct AccentRow: View {
    @Binding var selection: Accent

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Accent.allCases) { accent in
                let on = selection == accent
                Button {
                    selection = accent
                } label: {
                    Circle()
                        .fill(accent.color)
                        .frame(width: 32, height: 32)
                        .padding(5)
                        .overlay(Circle().strokeBorder(Color.primary, lineWidth: 2).opacity(on ? 1 : 0))
                        .frame(maxWidth: .infinity, minHeight: 48)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(accent.title)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .sensoryFeedback(.selection, trigger: selection)
    }
}
