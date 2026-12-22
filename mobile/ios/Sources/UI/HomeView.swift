import SwiftUI
import UIKit

struct HomeView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var input = ""
    @FocusState private var focused: Bool

    private static let examples = ["What time is it", "18% of 2400", "Timer 5 minutes", "Torch on"]

    private var accent: Color { model.settings.accent.color }
    private var empty: Bool { model.assistant.messages.isEmpty }
    private var trimmed: String { input.trimmingCharacters(in: .whitespacesAndNewlines) }

    private var phase: OrbPhase {
        if model.voice.listening { return .listening }
        if model.assistant.busy { return .thinking }
        if model.voice.speaking { return .speaking }
        return .idle
    }

    var body: some View {
        @Bindable var assistant = model.assistant
        NavigationStack {
            GeometryReader { geo in
                VStack(spacing: 0) {
                    hero(height: orbHeight(geo.size.height))
                    transcript
                }
                .animation(reduceMotion ? nil : .snappy(duration: 0.3), value: focused)
                .animation(reduceMotion ? nil : .snappy(duration: 0.3), value: empty)
            }
            .background(Theme.background.ignoresSafeArea())
            .safeAreaInset(edge: .bottom, spacing: 0) { composer(target: $assistant.target) }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    Text("KRATOS")
                        .font(.footnote.weight(.semibold))
                        .tracking(4)
                        .foregroundStyle(.secondary)
                        .accessibilityAddTraits(.isHeader)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    if !empty {
                        Button {
                            model.assistant.clear()
                        } label: {
                            Image(systemName: "square.and.pencil")
                        }
                        .accessibilityLabel("New conversation")
                    }
                }
            }
        }
        .sensoryFeedback(trigger: model.assistant.messages.count) { _, _ -> SensoryFeedback? in
            guard let last = model.assistant.messages.last, last.role == .assistant else { return nil }
            return last.isError ? .warning : .success
        }
    }

    // MARK: hero

    private func orbHeight(_ available: CGFloat) -> CGFloat {
        if focused || typeSize.isAccessibilitySize { return min(available * 0.24, 112) }
        return min(available * (empty ? 0.44 : 0.30), empty ? 264 : 176)
    }

    private func hero(height: CGFloat) -> some View {
        VStack(spacing: 4) {
            OrbView(phase: phase, accent: accent, frozen: model.frozenOrb, meter: model.voice.meter)
                .frame(height: height)
                .frame(maxWidth: .infinity)
                .contentShape(Circle())
                .accessibilityAddTraits(.isButton)
                .accessibilityHint("Starts or stops listening")
                .onTapGesture {
                    // The orb is the biggest button: it hushes, or listens like the microphone.
                    if model.voice.speaking { model.voice.stopSpeaking() } else { toggleListening() }
                }
            Text(phase.label)
                .font(.title2.weight(.semibold))
                .contentTransition(.opacity)
                .animation(.easeOut(duration: 0.18), value: phase.label)
            if let line = statusLine {
                Text(line)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
                    .truncationMode(.head)
            }
        }
        .padding(.horizontal, Theme.margin)
        .padding(.bottom, 8)
    }

    /// What is being heard, otherwise how the PC link stands.
    private var statusLine: String? {
        if model.voice.listening {
            return model.voice.partial.isEmpty ? "Speak now" : model.voice.partial
        }
        guard let pc = model.link.pc else { return nil }
        switch model.link.status {
        case .connected: return "Linked to \(pc.name)"
        case .connecting: return "Connecting to \(pc.name)"
        default: return "\(pc.name) is offline"
        }
    }

    // MARK: transcript

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if empty {
                    suggestions
                } else {
                    LazyVStack(alignment: .leading, spacing: 16) {
                        ForEach(model.assistant.messages) { m in
                            MessageRow(message: m).id(m.id)
                        }
                    }
                    .padding(.horizontal, Theme.margin)
                    .padding(.vertical, 12)
                }
            }
            .scrollDismissesKeyboard(.interactively)
            // Text fades out under the orb instead of being cut by a hard edge.
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom).frame(height: 16)
                    Color.black.ignoresSafeArea(edges: .bottom)
                }
            }
            .onAppear {
                if let last = model.assistant.messages.last { proxy.scrollTo(last.id, anchor: .bottom) }
            }
            .onChange(of: model.assistant.messages.count) {
                guard let last = model.assistant.messages.last else { return }
                withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) { proxy.scrollTo(last.id, anchor: .bottom) }
            }
        }
    }

    private var suggestions: some View {
        VStack(spacing: 12) {
            Text("Try one of these. No key or PC needed.")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            let columns = typeSize.isAccessibilitySize
                ? [GridItem(.flexible())]
                : [GridItem(.flexible(), spacing: 8), GridItem(.flexible())]
            LazyVGrid(columns: columns, spacing: 8) {
                ForEach(Self.examples, id: \.self) { example in
                    Button(example) { Task { await model.assistant.submit(example, to: .phone) } }
                        .buttonStyle(QuietButtonStyle(fill: true))
                }
            }
        }
        .padding(.horizontal, Theme.margin)
        .padding(.top, 16)
    }

    // MARK: composer

    private func composer(target: Binding<Target>) -> some View {
        VStack(spacing: 8) {
            if let failure = model.voice.failure {
                Text(failure).font(.footnote).foregroundStyle(.orange)
            }
            if model.voice.permission == .denied {
                Button("Allow the microphone and speech in Settings") {
                    if let u = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(u) }
                }
                .font(.footnote.weight(.semibold))
                .frame(minHeight: 44)
            }
            if model.assistant.busy {
                Button {
                    model.assistant.stop()
                    UINotificationFeedbackGenerator().notificationOccurred(.warning)
                } label: {
                    Label("Stop", systemImage: "stop.fill")
                }
                .buttonStyle(QuietButtonStyle(fill: false))
                .accessibilityIdentifier("stop")
            }
            if model.link.pc != nil {
                TargetSwitch(target: target)
            }
            HStack(spacing: 8) {
                TextField("Message", text: $input, prompt: Text(model.link.pc != nil && model.assistant.target == .pc ? "Ask the PC" : "Ask anything")
                    .foregroundStyle(Theme.placeholder))
                    .focused($focused)
                    .submitLabel(.send)
                    .onSubmit(send)
                    .padding(.horizontal, 20)
                    .frame(minHeight: 56)
                    .background(Theme.field, in: Capsule())
                    .contentShape(Capsule())
                    .onTapGesture { focused = true }
                actionButton
            }
        }
        .padding(.horizontal, Theme.margin)
        .padding(.vertical, 8)
        .background(Theme.background)
    }

    /// Microphone, or send while there is text, or stop while listening.
    private var actionButton: some View {
        let listening = model.voice.listening
        let sends = !listening && !trimmed.isEmpty
        return Button {
            if sends { send() } else { toggleListening() }
        } label: {
            Image(systemName: listening ? "stop.fill" : (sends ? "arrow.up" : "mic.fill"))
                .contentTransition(.symbolEffect(.replace))
                .font(.system(size: 22, weight: .semibold))
                .foregroundStyle(.black)
                .frame(width: 56, height: 56)
                .background(accent, in: Circle())
        }
        .buttonStyle(PressStyle())
        .sensoryFeedback(.impact(weight: .medium), trigger: listening)
        .accessibilityLabel(listening ? "Stop listening" : (sends ? "Send" : "Speak"))
        .accessibilityIdentifier("mic")
    }

    private func toggleListening() {
        if model.voice.listening {
            model.voice.stop()
            return
        }
        focused = false
        Task {
            await model.voice.start(localeID: model.settings.language.localeID) { text in
                Task { await model.assistant.submit(text) }
            }
        }
    }

    private func send() {
        guard !trimmed.isEmpty else { return }
        let text = trimmed
        input = ""
        Task { await model.assistant.submit(text) }
    }
}

/// "This iPhone / PC" with 44 pt targets.
struct TargetSwitch: View {
    @Binding var target: Target

    var body: some View {
        HStack(spacing: 4) {
            ForEach(Target.allCases) { option in
                let on = target == option
                Button {
                    target = option
                } label: {
                    Text(option.title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(on ? Color.primary : Color.secondary)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .background(on ? Color.white.opacity(0.12) : Color.clear, in: Capsule())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Send to \(option.title)")
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(4)
        .background(Theme.surface, in: Capsule())
        .sensoryFeedback(.selection, trigger: target)
    }
}

struct MessageRow: View {
    let message: ChatMessage

    var body: some View {
        Group {
            if message.role == .user {
                HStack {
                    Spacer(minLength: 48)
                    Text(message.text)
                        .font(.body)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 8)
                        .background(Theme.field, in: RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
                }
            } else {
                VStack(alignment: .leading, spacing: 4) {
                    if message.target == .pc {
                        Label("From the PC", systemImage: "desktopcomputer")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                    }
                    Text(message.text)
                        .font(.body)
                        .foregroundStyle(message.isError ? Color.orange : Color.primary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .contextMenu {
            Button {
                UIPasteboard.general.string = message.text
            } label: {
                Label("Copy", systemImage: "doc.on.doc")
            }
        }
    }
}
