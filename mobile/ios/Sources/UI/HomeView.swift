import SwiftUI

struct HomeView: View {
    @Environment(AppModel.self) private var model
    @State private var input = ""
    @FocusState private var focused: Bool

    private var phase: OrbPhase {
        if model.voice.listening { return .listening }
        if model.assistant.busy { return .thinking }
        if model.voice.speaking { return .speaking }
        return .idle
    }

    var body: some View {
        @Bindable var a = model.assistant
        ZStack {
            Color.black.ignoresSafeArea()
            VStack(spacing: 0) {
                header(target: $a.target)
                OrbView(phase: phase, accent: model.settings.accent.color, frozen: model.frozenOrb)
                    .frame(maxHeight: 250)
                    .padding(.top, 4)
                transcript
                inputBar
            }
        }
        .onTapGesture { focused = false }
    }

    private func header(target: Binding<Target>) -> some View {
        HStack(spacing: 12) {
            Text("KRATOS")
                .font(.system(.footnote, design: .default, weight: .semibold))
                .tracking(3)
                .foregroundStyle(.secondary)
            Spacer()
            Picker("Target", selection: target) {
                ForEach(Target.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented)
            .frame(width: 190)
            .accessibilityLabel("Send to")
        }
        .padding(.horizontal, 20)
        .padding(.top, 8)
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if model.assistant.messages.isEmpty {
                    VStack(spacing: 6) {
                        Text("Say or type something.")
                            .font(.headline)
                        Text("“timer 5 minutes”, “torch on”, “open youtube”, “battery kitni hai”")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.top, 24)
                    .padding(.horizontal, 32)
                } else {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        ForEach(model.assistant.messages) { m in
                            MessageRow(message: m).id(m.id)
                        }
                    }
                    .padding(.horizontal, 20)
                    .padding(.vertical, 12)
                }
            }
            .scrollIndicators(.hidden)
            .onChange(of: model.assistant.messages.count) {
                if let last = model.assistant.messages.last { withAnimation { proxy.scrollTo(last.id, anchor: .bottom) } }
            }
        }
    }

    private var inputBar: some View {
        VStack(spacing: 8) {
            if let f = model.voice.failure {
                Text(f).font(.footnote).foregroundStyle(.orange)
            }
            if model.voice.permission == .denied {
                HStack(spacing: 6) {
                    Text("Microphone or speech access is off.")
                    Button("Open Settings") {
                        if let u = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(u) }
                    }
                }
                .font(.footnote)
                .foregroundStyle(.orange)
            }
            if model.voice.listening, !model.voice.partial.isEmpty {
                Text(model.voice.partial).font(.callout).foregroundStyle(.secondary).lineLimit(2)
            }
            HStack(spacing: 12) {
                TextField(model.assistant.target == .pc ? "Ask the PC" : "Message", text: $input, axis: .vertical)
                    .lineLimit(1...3)
                    .focused($focused)
                    .submitLabel(.send)
                    .onSubmit(send)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 14)
                    .background(.ultraThinMaterial, in: Capsule())
                micButton
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 8)
        .padding(.bottom, 8)
    }

    private var micButton: some View {
        let on = model.voice.listening
        return Button {
            focused = false
            if on {
                model.voice.stop()
            } else {
                Task {
                    await model.voice.start(localeID: model.settings.language.localeID) { text in
                        Task { await model.assistant.submit(text) }
                    }
                }
            }
        } label: {
            Image(systemName: on ? "stop.fill" : "mic.fill")
                .font(.system(size: 26, weight: .semibold))
                .foregroundStyle(.black)
                .frame(width: 64, height: 64)
                .background(model.settings.accent.color, in: Circle())
                .scaleEffect(on ? 1.08 : 1)
                .animation(.spring(response: 0.3, dampingFraction: 0.7), value: on)
        }
        .buttonStyle(.plain)
        .sensoryFeedback(.impact(weight: .medium), trigger: on)
        .accessibilityLabel(on ? "Stop listening" : "Speak")
        .accessibilityIdentifier("mic")
    }

    private func send() {
        let t = input
        input = ""
        Task { await model.assistant.submit(t) }
    }
}

struct MessageRow: View {
    let message: ChatMessage

    var body: some View {
        if message.role == .user {
            HStack {
                Spacer(minLength: 48)
                Text(message.text)
                    .font(.callout)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background(Color.white.opacity(0.10), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            }
        } else {
            VStack(alignment: .leading, spacing: 3) {
                if message.target == .pc {
                    Text("PC").font(.caption2.weight(.semibold)).foregroundStyle(.secondary)
                }
                Text(message.text)
                    .font(.body)
                    .foregroundStyle(message.isError ? Color.orange : Color.primary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
