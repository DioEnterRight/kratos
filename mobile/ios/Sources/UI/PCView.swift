import SwiftUI
import UIKit

struct PCView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.scenePhase) private var scenePhase
    @State private var ask = ""
    @State private var screen: UIImage?
    @State private var screenBusy = false
    @State private var screenError: String?
    @State private var showScreen = false
    @State private var note: String?
    @State private var stopNote: String?
    @State private var stops = 0
    @State private var pressing = false
    @State private var confirmHard = false
    @FocusState private var focused: Bool

    private var link: LinkManager { model.link }
    private var connected: Bool { link.status == .connected }
    private var accent: Color { model.settings.accent.color }

    var body: some View {
        NavigationStack {
            Group {
                if link.pc == nil {
                    empty
                } else {
                    content
                }
            }
            .background(Theme.background.ignoresSafeArea())
            .navigationTitle("PC")
        }
        .onAppear { if model.demo, link.pc != nil, screen == nil { screen = Self.demoScreen() } }
        .alert("Hard stop the PC?", isPresented: $confirmHard) {
            Button("Hard stop", role: .destructive) { hardStop() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Everything KRATOS is doing on the PC stops and stays stopped. Only someone at the PC can start it again.")
        }
        .fullScreenCover(isPresented: $showScreen) {
            if let screen { ScreenViewer(image: screen) }
        }
        .onChange(of: scenePhase) { _, phase in
            // Nothing from the PC is kept once KRATOS leaves the screen.
            if phase == .background {
                showScreen = false
                if !model.demo { screen = nil }
            }
        }
    }

    private var empty: some View {
        ContentUnavailableView {
            Label("No PC paired", systemImage: "desktopcomputer")
        } description: {
            Text("Pair once to ask your PC from here, see its screen and move the clipboard. KRATOS works on this iPhone without it.")
        } actions: {
            Button("Pair a PC") { model.showPair = true }
                .buttonStyle(PrimaryButtonStyle(accent: accent))
        }
    }

    private var content: some View {
        ScrollView {
            VStack(spacing: 12) {
                statusCard
                if connected {
                    if let s = link.state { stateCard(s) }
                    askCard
                    screenCard
                    clipCard
                    alertsCard
                }
            }
            .padding(.horizontal, Theme.margin)
            .padding(.vertical, 8)
        }
        .scrollDismissesKeyboard(.interactively)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if connected, !focused { stopBar }
        }
    }

    // MARK: status

    private var statusCard: some View {
        Card {
            HStack(spacing: 12) {
                Circle().fill(statusColor).frame(width: 12, height: 12).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text(link.pc?.name ?? "PC").font(.headline)
                    Text(statusText).font(.subheadline).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .accessibilityElement(children: .combine)
            if !connected {
                Button("Reconnect") { link.nudge(force: true) }
                    .buttonStyle(QuietButtonStyle(fill: true))
                Text("iPhone pauses the link while KRATOS is in the background. It reconnects when you come back.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
        }
    }

    private var statusColor: Color {
        switch link.status {
        case .connected: return .green
        case .connecting: return .orange
        default: return .red
        }
    }

    private var statusText: String {
        switch link.status {
        case .connected: return "Linked over your network"
        case .connecting: return "Connecting"
        case .offline(let why): return why
        case .unpaired: return "Not paired"
        }
    }

    // MARK: state

    static func activity(_ mode: String) -> String {
        switch mode {
        case "idle": return "Ready"
        case "executing": return "Working"
        case "halted": return "Stopped"
        default: return mode.capitalized
        }
    }

    /// The PC sends an internal brain name; show something a person would say.
    static func modelName(_ brain: String) -> String {
        let b = brain.lowercased()
        if b.contains("gemini") { return "Gemini" }
        if b.contains("claude") { return "Claude" }
        if b.contains("gpt") || b.contains("openai") { return "OpenAI" }
        if b.contains("ollama") || b.contains("llama") || b.contains("local") { return "runs on the PC" }
        return brain
    }

    private func stateCard(_ s: PCState) -> some View {
        Card {
            let layout = typeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
                : AnyLayout(HStackLayout(alignment: .top, spacing: 12))
            layout {
                stat("Activity", s.halted ? "Stopped" : Self.activity(s.mode))
                stat("CPU", "\(s.cpu)%")
                stat("Memory", "\(s.ram)%")
            }
            if !s.brain.isEmpty {
                Text("Model: \(Self.modelName(s.brain))").font(.footnote).foregroundStyle(.secondary)
            }
            if s.halted {
                Label("Hard stop is on. Release it at the PC.", systemImage: "hand.raised.fill")
                    .font(.subheadline.weight(.semibold)).foregroundStyle(.red)
            }
            if let pending = s.pending {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Label("Needs your OK at the PC", systemImage: "exclamationmark.shield.fill")
                        .font(.subheadline.weight(.semibold)).foregroundStyle(.orange)
                    Text(pending).font(.body)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }

    private func stat(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.footnote).foregroundStyle(.secondary)
            Text(value).font(.title3.weight(.semibold).monospacedDigit()).lineLimit(1).minimumScaleFactor(0.7)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    // MARK: ask

    private var askCard: some View {
        Card {
            Text("Ask the PC").font(.headline)
            HStack(spacing: 8) {
                TextField("Ask the PC", text: $ask, prompt: Text("Open Chrome").foregroundStyle(Theme.placeholder))
                    .focused($focused)
                    .submitLabel(.send)
                    .onSubmit(sendAsk)
                    .padding(.horizontal, 16)
                    .frame(minHeight: 48)
                    .background(Theme.field, in: Capsule())
                Button(action: sendAsk) {
                    Image(systemName: "arrow.up")
                        .font(.system(size: 18, weight: .semibold))
                        .foregroundStyle(.black)
                        .frame(width: 48, height: 48)
                        .background(accent, in: Circle())
                }
                .buttonStyle(PressStyle())
                .opacity(canAsk ? 1 : 0.4)
                .disabled(!canAsk)
                .accessibilityLabel("Send to PC")
            }
            if model.assistant.busy {
                HStack(spacing: 8) {
                    ProgressView()
                    Text("Working").font(.subheadline).foregroundStyle(.secondary)
                }
            } else if let reply = model.assistant.pcReply {
                Text(reply.text)
                    .font(.body)
                    .foregroundStyle(reply.isError ? Color.orange : Color.primary)
                    .textSelection(.enabled)
            }
        }
    }

    private var canAsk: Bool { connected && !ask.trimmingCharacters(in: .whitespaces).isEmpty }

    private func sendAsk() {
        guard canAsk else { return }
        let text = ask
        ask = ""
        focused = false
        Task { await model.assistant.submit(text, to: .pc) }
    }

    // MARK: stop

    private var stopBar: some View {
        VStack(spacing: 4) {
            Label("Stop", systemImage: "stop.fill")
                .font(.headline)
                .foregroundStyle(.white)
                .frame(maxWidth: .infinity, minHeight: 52)
                .background(Theme.danger, in: Capsule())
                .scaleEffect(pressing ? 0.97 : 1)
                .animation(.snappy(duration: 0.18), value: pressing)
                .contentShape(Capsule())
                .onTapGesture { stop() }
                .onLongPressGesture(minimumDuration: 0.8, perform: { confirmHard = true }, onPressingChanged: { pressing = $0 })
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Stop")
                .accessibilityHint("Stops the running task on the PC")
                .accessibilityAddTraits(.isButton)
                .accessibilityAction { stop() }
                .accessibilityAction(named: "Hard stop") { confirmHard = true }
            Text(stopNote ?? "Hold for a hard stop")
                .font(.footnote)
                .foregroundStyle(.secondary)
        }
        .padding(.horizontal, Theme.margin)
        .padding(.top, 8)
        .padding(.bottom, 4)
        .background(Theme.background)
        .sensoryFeedback(.warning, trigger: stops)
    }

    private func stop() {
        stops += 1
        show(stopNote: link.cancel() ? "Stop sent" : "Not sent. The PC is not connected.")
    }

    private func hardStop() {
        stops += 1
        show(stopNote: link.hardStop() ? "Hard stop sent" : "Not sent. The PC is not connected.")
    }

    private func show(stopNote text: String) {
        stopNote = text
        UIAccessibility.post(notification: .announcement, argument: text)
        Task {
            try? await Task.sleep(nanoseconds: 2_500_000_000)
            if stopNote == text { stopNote = nil }
        }
    }

    // MARK: screen

    private var screenCard: some View {
        Card {
            HStack {
                Text("PC screen").font(.headline)
                Spacer()
                if screenBusy {
                    ProgressView()
                } else if screen != nil {
                    Button { Task { await refreshScreen() } } label: {
                        Image(systemName: "arrow.clockwise").font(.body.weight(.semibold)).frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Refresh")
                }
            }
            if let screen, scenePhase != .active {
                // The app switcher takes its picture now: show none of the PC.
                RoundedRectangle(cornerRadius: Theme.control, style: .continuous)
                    .fill(Theme.field)
                    .aspectRatio(screen.size, contentMode: .fit)
            } else if let screen {
                Button { showScreen = true } label: {
                    Image(uiImage: screen)
                        .resizable()
                        .scaledToFit()
                        .clipShape(RoundedRectangle(cornerRadius: Theme.control, style: .continuous))
                }
                .buttonStyle(.plain)
                .accessibilityLabel("PC screen")
                .accessibilityHint("Opens full screen")
            } else if link.state?.screen == false {
                Text("The PC screen is off or locked.").font(.subheadline).foregroundStyle(.secondary)
            } else {
                Button("Show what's on the PC") { Task { await refreshScreen() } }
                    .buttonStyle(QuietButtonStyle(fill: true))
            }
            if let error = screenError { Text(error).font(.footnote).foregroundStyle(.orange) }
        }
    }

    private func refreshScreen() async {
        guard connected, !screenBusy else { return }
        screenBusy = true
        screenError = nil
        defer { screenBusy = false }
        do {
            screen = try await link.screen()
        } catch {
            screenError = (error as? LinkError)?.errorDescription ?? "Could not get the screen. Try again."
        }
    }

    // MARK: clipboard and alerts

    private var clipCard: some View {
        Card {
            Text("Clipboard").font(.headline)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) { clipButtons }
                VStack(spacing: 8) { clipButtons }
            }
            if let note { Text(note).font(.footnote).foregroundStyle(.secondary) }
        }
    }

    @ViewBuilder private var clipButtons: some View {
        Button { Task { await sendClip() } } label: { Label("Send to PC", systemImage: "arrow.up.doc") }
            .buttonStyle(QuietButtonStyle(fill: true))
        Button { Task { await getClip() } } label: { Label("Get from PC", systemImage: "arrow.down.doc") }
            .buttonStyle(QuietButtonStyle(fill: true))
    }

    private func sendClip() async {
        guard let text = UIPasteboard.general.string, !text.isEmpty else {
            note = "Copy something on this iPhone first."
            return
        }
        do {
            try await link.clipSet(text)
            note = "Now on the PC clipboard."
        } catch {
            note = (error as? LinkError)?.errorDescription ?? "Could not send it."
        }
    }

    private func getClip() async {
        do {
            let text = try await link.clipGet()
            if text.isEmpty {
                note = "The PC clipboard is empty."
            } else {
                DeviceActions.copyFromPC(text)
                note = "Copied from the PC. It clears after 10 minutes."
            }
        } catch {
            note = (error as? LinkError)?.errorDescription ?? "Could not read the PC clipboard."
        }
    }

    @ViewBuilder private var alertsCard: some View {
        if !link.events.isEmpty {
            Card {
                Text("From the PC").font(.headline)
                ForEach(Array(link.events.suffix(3).reversed())) { event in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(event.title).font(.subheadline.weight(.semibold))
                        if !event.text.isEmpty {
                            Text(event.text).font(.subheadline).foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }

    /// Stand-in picture for screenshot runs (-demo); the app never shows it otherwise.
    static func demoScreen() -> UIImage {
        let size = CGSize(width: 640, height: 360)
        return UIGraphicsImageRenderer(size: size).image { context in
            UIColor(red: 0.07, green: 0.10, blue: 0.16, alpha: 1).setFill()
            context.fill(CGRect(origin: .zero, size: size))
            func window(_ rect: CGRect) {
                UIColor(white: 0.17, alpha: 1).setFill()
                UIBezierPath(roundedRect: rect, cornerRadius: 8).fill()
                UIColor(white: 0.24, alpha: 1).setFill()
                UIBezierPath(roundedRect: CGRect(x: rect.minX, y: rect.minY, width: rect.width, height: 24),
                             byRoundingCorners: [.topLeft, .topRight], cornerRadii: CGSize(width: 8, height: 8)).fill()
                UIColor(white: 0.45, alpha: 1).setFill()
                for row in 0..<Int((rect.height - 48) / 20) {
                    let width = rect.width - 32 - CGFloat((row * 47) % 90)
                    UIBezierPath(roundedRect: CGRect(x: rect.minX + 16, y: rect.minY + 40 + CGFloat(row) * 20, width: width, height: 8),
                                 cornerRadius: 4).fill()
                }
            }
            window(CGRect(x: 40, y: 32, width: 340, height: 240))
            window(CGRect(x: 300, y: 80, width: 300, height: 232))
            UIColor(white: 0.12, alpha: 1).setFill()
            context.fill(CGRect(x: 0, y: 332, width: 640, height: 28))
            UIColor(white: 0.55, alpha: 1).setFill()
            for i in 0..<5 { UIBezierPath(roundedRect: CGRect(x: 260 + i * 28, y: 338, width: 16, height: 16), cornerRadius: 4).fill() }
        }
    }
}

/// The PC screen, full size, with pinch to zoom.
struct ScreenViewer: View {
    let image: UIImage
    @Environment(\.dismiss) private var dismiss

    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationStack {
            ZoomableImage(image: image)
                .opacity(scenePhase == .active ? 1 : 0)
                .ignoresSafeArea(edges: .bottom)
                .background(Color.black.ignoresSafeArea())
                .navigationTitle("PC screen")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .preferredColorScheme(.dark)
    }
}

struct ZoomableImage: UIViewRepresentable {
    let image: UIImage

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIScrollView {
        let scroll = UIScrollView()
        scroll.minimumZoomScale = 1
        scroll.maximumZoomScale = 6
        scroll.delegate = context.coordinator
        let view = UIImageView(image: image)
        view.contentMode = .scaleAspectFit
        view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.isAccessibilityElement = true
        view.accessibilityLabel = "PC screen"
        scroll.addSubview(view)
        context.coordinator.view = view
        return scroll
    }

    func updateUIView(_ scroll: UIScrollView, context: Context) {
        context.coordinator.view?.image = image
    }

    final class Coordinator: NSObject, UIScrollViewDelegate {
        weak var view: UIImageView?
        func viewForZooming(in scrollView: UIScrollView) -> UIView? { view }
    }
}
