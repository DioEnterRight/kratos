import SwiftUI
import UIKit

struct HomeView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var input = ""
    @State private var quote: Quote?
    @State private var focused = false
    @State private var confirmHard = false

    private static let phoneIdeas = ["What time is it", "18% of 2400", "5 minute timer", "Torch on"]
    private static let pcIdeas = ["What is on my screen?", "Open Chrome", "Mute the volume"]

    private var accent: Color { model.settings.accent.color }
    private var messages: [ChatMessage] { model.assistant.messages }
    private var toPC: Bool { model.link.pc != nil && model.assistant.target == .pc }
    private var linked: Bool { model.link.status == .connected }
    /// With a conversation, shared text or while typing, the header is one line and the words get the room.
    private var collapsed: Bool { focused || quote != nil || messages.contains { $0.role == .assistant } }

    var body: some View {
        GeometryReader { geo in
            VStack(spacing: 0) {
                header(room: geo.size.height)
                transcript
            }
            .animation(reduceMotion ? nil : .smooth(duration: 0.35), value: collapsed)
        }
        .background(Theme.background.ignoresSafeArea())
        .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        .hardStopAlert($confirmHard) { model.link.hardStop() }
        .sensoryFeedback(trigger: messages.count) { _, _ -> SensoryFeedback? in
            guard let last = messages.last, last.role == .assistant else { return nil }
            return last.isError ? .warning : .success
        }
        #if DEBUG
        .onAppear {
            if model.demoScene == .quote, quote == nil {
                quote = Quote("Your parcel could not be delivered. Reply with your card number to book a new date.")
            }
        }
        #endif
    }

    // MARK: header

    private func header(room: CGFloat) -> some View {
        let phase = model.phase
        // The halo needs air around the sphere, so the frame is larger than what reads as the orb.
        let size: CGFloat = collapsed ? 72 : min(room * (typeSize.isAccessibilitySize ? 0.34 : 0.56), 340)
        let layout = collapsed ? AnyLayout(HStackLayout(spacing: 4)) : AnyLayout(VStackLayout(spacing: 0))
        return VStack(spacing: 0) {
            if !collapsed {
                Text("KRATOS")
                    .font(.footnote.weight(.semibold))
                    .tracking(4)
                    .foregroundStyle(.secondary)
                    .padding(.top, 12)
                    .accessibilityAddTraits(.isHeader)
            }
            layout {
                OrbView(phase: phase, accent: accent, frozen: model.frozenOrb, meter: model.voice.meter)
                    .frame(width: size, height: size)
                    .padding(collapsed ? -8 : -size * 0.04)
                    .contentShape(Circle())
                    .accessibilityAddTraits(.isButton)
                    .accessibilityValue(stateWord(phase))
                    .accessibilityHint(phase.running ? "Stops" : "Starts or stops listening")
                    // The orb is the biggest button: it stops what runs, or listens like the microphone.
                    .onTapGesture { if phase.running { stop() } else { toggleListening() } }
                words(phase)
                if collapsed {
                    Spacer(minLength: 4)
                    if !messages.isEmpty {
                        Button { model.assistant.clear() } label: {
                            Image(systemName: "square.and.pencil")
                                .font(.system(size: 19, weight: .medium))
                                .foregroundStyle(accent)
                                .frame(width: 44, height: 44)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(PressStyle())
                        .accessibilityLabel("New chat")
                    }
                }
            }
            // Keeps the light of the core below the status bar of a phone without a notch.
            .padding(.top, collapsed ? 8 : 0)
            .padding(.leading, collapsed ? 12 : Theme.margin)
            .padding(.trailing, collapsed ? 8 : Theme.margin)
        }
        .frame(maxWidth: .infinity)
    }

    /// The PC is on its way: neither offline nor there yet.
    private var connecting: Bool { toPC && model.link.status == .connecting }

    private func stateWord(_ phase: OrbPhase) -> String {
        if toPC, linked, !model.voice.listening, model.link.state?.pending != nil { return "Needs your OK" }
        return connecting && phase == .offline ? "Connecting" : phase.label
    }

    @ViewBuilder private func words(_ phase: OrbPhase) -> some View {
        let word = stateWord(phase)
        if collapsed {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(word).font(.headline)
                    Text(statusLine).font(.subheadline).foregroundStyle(.secondary)
                }
                .fixedSize()
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(word).font(.headline).fixedSize()
                    if !typeSize.isAccessibilitySize {
                        Text(shortStatus).font(.subheadline).foregroundStyle(.secondary).truncationMode(.middle)
                    }
                }
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine)
        } else {
            VStack(spacing: 6) {
                Text(word)
                    .font(.title.weight(.semibold))
                    .contentTransition(.opacity)
                    .animation(.easeOut(duration: 0.18), value: word)
                Text(statusLine)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
                    .truncationMode(model.voice.listening ? .head : .middle)
                    // Takes its second line before it gives up letters.
                    .fixedSize(horizontal: false, vertical: true)
                if case .offline = model.link.status {
                    Button("Try again") { model.link.nudge(force: true) }
                        .buttonStyle(QuietButtonStyle())
                        .padding(.top, 6)
                }
            }
        }
    }

    /// What is being heard, otherwise where questions can go.
    private var statusLine: String {
        if model.voice.listening {
            // With a conversation the words appear in it as they are heard.
            return model.voice.partial.isEmpty || collapsed ? "Go ahead" : model.voice.partial
        }
        guard let pc = model.link.pc else { return "This iPhone only" }
        switch model.link.status {
        case .connected: return model.link.state?.halted == true ? "Hard stop is on. Release it on the PC." : "Linked to \(pc.name)"
        case .connecting: return connecting && model.phase == .offline ? pc.name : "Connecting to \(pc.name)"
        default: return "\(pc.name) is not reachable"
        }
    }

    /// Beside the state word, where the whole sentence does not fit.
    private var shortStatus: String {
        guard !model.voice.listening, let pc = model.link.pc else { return statusLine }
        switch model.link.status {
        case .connected: return model.link.state?.halted == true ? "Hard stop is on" : pc.name
        case .connecting: return connecting && model.phase == .offline ? pc.name : "Connecting"
        default: return "PC not reachable"
        }
    }

    // MARK: transcript

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                // The first words about shared text show here too: the header has no room for them.
                if messages.isEmpty, !(collapsed && model.voice.listening && !model.voice.partial.isEmpty) {
                    // Not while listening or asking about shared text: then there is something to say already.
                    if !model.voice.listening, quote == nil { ideas }
                } else {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        // The space above a message is part of it: scrolled to the top, its first line is below the fade.
                        ForEach(messages) { m in
                            MessageRow(message: m)
                                .padding(.top, 16)
                                // The space over the fade belongs to the last one, so scrolling to it clears the fade.
                                .padding(.bottom, m.id == messages.last?.id && model.voice.partial.isEmpty ? 28 : 0)
                                .id(m.id)
                        }
                        if model.voice.listening, !model.voice.partial.isEmpty {
                            MessageRow(message: ChatMessage(role: .user, text: model.voice.partial))
                                .padding(.top, 16)
                                .padding(.bottom, 28)
                                .id("live")
                        }
                    }
                    .padding(.horizontal, Theme.margin)
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .scrollDismissesKeyboard(.interactively)
            // Text fades out under the header instead of being cut by a hard edge.
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom).frame(height: 16)
                    Color.black.ignoresSafeArea(edges: .bottom)
                }
            }
            .onAppear {
                if let last = messages.last { proxy.scrollTo(last.id, anchor: .top) }
            }
            .task(id: focused) {
                guard focused, let last = messages.last else { return }
                // Once the keyboard is up, what was said last must still be in view.
                try? await Task.sleep(nanoseconds: 350_000_000)
                guard !Task.isCancelled else { return }
                withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) { proxy.scrollTo(last.id) }
            }
            .onChange(of: model.voice.partial) { _, words in
                if !words.isEmpty { proxy.scrollTo("live", anchor: .bottom) }
            }
            .onChange(of: messages.count) {
                guard let last = messages.last else { return }
                // From its first line, so a long answer is read from the start.
                withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) { proxy.scrollTo(last.id, anchor: .top) }
            }
        }
    }

    private var ideas: some View {
        ChipFlow {
            ForEach(toPC ? Self.pcIdeas : Self.phoneIdeas, id: \.self) { idea in
                Button(idea) {
                    model.voice.failure = nil
                    Task { await model.assistant.submit(idea) }
                }
                    .buttonStyle(QuietButtonStyle())
            }
        }
        .padding(.horizontal, Theme.margin)
        .padding(.top, 24)
        .padding(.bottom, 28)
    }

    // MARK: composer

    private var composer: some View {
        @Bindable var assistant = model.assistant
        return VStack(spacing: 8) {
            if let failure = model.voice.failure {
                Text(failure).font(.footnote).foregroundStyle(Theme.attention)
            }
            if model.voice.permission == .denied {
                Button("Allow the microphone and speech in Settings") {
                    if let u = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(u) }
                }
                .font(.footnote.weight(.semibold))
                .frame(minHeight: 44)
            }
            if model.link.pc != nil {
                TargetSwitch(target: $assistant.target)
            }
            AskBox(text: $input, quote: $quote, focused: $focused, prompt: toPC ? "Ask your PC" : "Ask anything", accent: accent, send: send) {
                if model.phase.running {
                    StopButton(hold: linked ? { confirmHard = true } : nil, stop: stop)
                        .transition(.opacity)
                } else if model.voice.listening || input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    micButton
                        .transition(.opacity)
                }
            }
            .animation(.snappy(duration: 0.18), value: model.phase.running)
        }
        .padding(.horizontal, Theme.margin)
        .padding(.vertical, 8)
        .bottomBar()
    }

    private var micButton: some View {
        let listening = model.voice.listening
        return Button(action: toggleListening) {
            Image(systemName: listening ? "checkmark" : "mic.fill")
                .contentTransition(.symbolEffect(.replace))
                .font(.system(size: 22, weight: .semibold))
                .foregroundStyle(.black)
                .frame(width: 56, height: 56)
                .background(accent, in: Circle())
        }
        .buttonStyle(PressStyle())
        .sensoryFeedback(.impact(weight: .medium), trigger: listening)
        .accessibilityLabel(listening ? "Done speaking" : "Speak")
        .accessibilityIdentifier("mic")
    }

    private func toggleListening() {
        if model.voice.listening {
            model.voice.stop()
            return
        }
        focused = false
        model.assistant.resume()
        Task {
            await model.voice.start(localeID: model.settings.language.localeID) { text in
                let about = quote
                quote = nil
                Task { await model.assistant.submit(text, quote: about) }
            }
        }
    }

    private func send() {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        let about = quote
        model.voice.failure = nil
        input = ""
        quote = nil
        Task { await model.assistant.submit(text, quote: about) }
    }

    private func stop() { model.assistant.stop() }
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
                        .frame(maxWidth: .infinity, minHeight: 36)
                        .background(on ? Color.white.opacity(0.14) : Color.clear, in: Capsule())
                        .padding(.vertical, 4)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Send to \(option.title)")
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(.horizontal, 4)
        .background(Color(white: 0.09), in: Capsule())
        .sensoryFeedback(.selection, trigger: target)
    }
}

/// The user's words dim and to the right, KRATOS bright and across the page.
struct MessageRow: View {
    let message: ChatMessage

    var body: some View {
        Group {
            if message.role == .user {
                HStack {
                    Spacer(minLength: 48)
                    VStack(alignment: .leading, spacing: 6) {
                        if let quote = message.quote {
                            HStack(spacing: 8) {
                                Capsule().fill(Theme.placeholder).frame(width: 2)
                                Text(quote).font(.footnote).foregroundStyle(.secondary).lineLimit(2)
                            }
                            .fixedSize(horizontal: false, vertical: true)
                        }
                        Text(message.text).font(.body).foregroundStyle(Theme.dim)
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 10)
                    .background(Theme.surface, in: RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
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
                        .lineSpacing(3)
                        .foregroundStyle(message.isError ? Theme.attention : Color.primary)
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
