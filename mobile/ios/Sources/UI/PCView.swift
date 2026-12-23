import SwiftUI
import UIKit

struct PCView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var ask = ""
    @State private var quote: Quote?
    @State private var focused = false
    @State private var pictureBusy = false
    @State private var pictureError: String?
    @State private var showViewer = false
    @State private var note: String?
    @State private var confirmHard = false

    private var link: LinkManager { model.link }
    private var connected: Bool { link.status == .connected }
    private var accent: Color { model.settings.accent.color }
    /// A task of the PC, or an answer this iPhone waits for from it.
    private var running: Bool { connected && (link.state?.running == true || model.assistant.waitsForPC) }

    var body: some View {
        NavigationStack {
            Group {
                if link.pc == nil { unpaired } else { content }
            }
            .background(Theme.background.ignoresSafeArea())
            .navigationTitle("Your PC")
            // At large text the title gives its room to what needs the user.
            .navigationBarTitleDisplayMode(typeSize.isAccessibilitySize || link.pc == nil ? .inline : .large)
        }
        .hardStopAlert($confirmHard) { link.hardStop() }
        .fullScreenCover(isPresented: $showViewer) { ScreenViewer() }
        .onChange(of: link.pc) {
            // Another PC, or none: nothing of the last one stays on screen.
            showViewer = false
            pictureError = nil
            note = nil
            model.assistant.pcReply = nil
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background, !model.demo { showViewer = false }
        }
        #if DEBUG
        .onAppear { if model.demoScene == .viewer { showViewer = true } }
        #endif
    }

    private var unpaired: some View {
        ScrollView {
            VStack(spacing: 12) {
                OrbView(phase: .offline, accent: accent, frozen: model.frozenOrb)
                    .frame(width: 220, height: 220)
                    .accessibilityHidden(true)
                Text("Pair your PC")
                    .font(.title2.weight(.semibold))
                    .accessibilityAddTraits(.isHeader)
                Text("Ask it from here, see its screen and share the clipboard.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 32)
                if let why = link.lastError {
                    Text(why).font(.footnote).foregroundStyle(Theme.attention).multilineTextAlignment(.center)
                }
                Button("Pair a PC") { model.showPair = true }
                    .buttonStyle(PrimaryButtonStyle(accent: accent))
                    .padding(.top, 12)
                Text("KRATOS works on this iPhone without it.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            .frame(maxWidth: .infinity)
            .padding(Theme.margin)
        }
        .scrollBounceBehavior(.basedOnSize)
        .fadedEdges()
    }

    private var content: some View {
        ScrollViewReader { proxy in
            page.task(id: focused) {
                guard focused else { return }
                // Once the keyboard and the Stop bar have taken their room, the field must still be in view.
                try? await Task.sleep(nanoseconds: 350_000_000)
                guard !Task.isCancelled else { return }
                withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) { proxy.scrollTo("ask", anchor: .center) }
            }
        }
    }

    private var page: some View {
        ScrollView {
            VStack(spacing: 12) {
                if connected, let pending = link.state?.pending { approvalCard(pending) }
                statusCard
                if connected {
                    askCard
                    screenCard
                    clipCard
                    alertsCard
                }
            }
            .padding(.horizontal, Theme.margin)
            .padding(.top, 12)
            .padding(.bottom, 28)
        }
        .scrollDismissesKeyboard(.interactively)
        // The Stop bar brings its own fade.
        .fadedEdges(bottom: !running)
        // Stays reachable above the keyboard too.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if running {
                StopBar(hold: { confirmHard = true }) { model.assistant.stop() }
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.snappy(duration: 0.25), value: running)
    }

    // MARK: approval and status

    private func approvalCard(_ pending: String) -> some View {
        Card(outline: Theme.attention) {
            VStack(alignment: .leading, spacing: 8) {
                Label("Needs your OK", systemImage: "hand.raised.fill")
                    .font(.headline)
                    .foregroundStyle(Theme.attention)
                Text(pending).font(.body)
                Text("Approve on your PC").font(.subheadline).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .combine)
        }
        .accessibilityIdentifier("approval")
    }

    private var statusCard: some View {
        Card {
            VStack(alignment: .leading, spacing: 6) {
                Text(word).font(.title2.weight(.semibold)).contentTransition(.opacity)
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Circle().fill(statusColor).frame(width: 8, height: 8).alignmentGuide(.firstTextBaseline) { $0[.bottom] + 1 }
                    Text(link.pc?.name ?? "PC").font(.subheadline).foregroundStyle(.secondary)
                }
            }
            .accessibilityElement(children: .combine)
            if connected, let s = link.state {
                if s.halted {
                    Text("Hard stop is on. Release it on the PC.").font(.subheadline).foregroundStyle(Theme.danger)
                }
                metrics(s)
            } else if case .offline(let why) = link.status {
                Text(why).font(.subheadline).foregroundStyle(.secondary)
                Button("Try again") { link.nudge(force: true) }
                    .buttonStyle(QuietButtonStyle(fill: true))
                    .accessibilityIdentifier("retry")
                Text("iPhone pauses the link while KRATOS is in the background. It reconnects when you come back.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
        }
    }

    private var word: String {
        switch link.status {
        case .connected: return link.state?.word ?? "Ready"
        case .connecting: return "Connecting"
        default: return "Offline"
        }
    }

    private var statusColor: Color {
        switch link.status {
        case .connected: return Theme.success
        case .connecting: return Theme.attention
        default: return Theme.danger
        }
    }

    @ViewBuilder private func metrics(_ s: PCState) -> some View {
        let values: [(String, Int)] = [("CPU", s.cpu), ("Memory", s.ram)] + (s.battery.map { [("Battery", $0)] } ?? [])
        if typeSize.isAccessibilitySize {
            VStack(spacing: 4) {
                ForEach(values, id: \.0) { name, value in
                    HStack {
                        Text(name).foregroundStyle(.secondary)
                        Spacer()
                        Text("\(value)%").monospacedDigit().fontWeight(.semibold)
                    }
                    .font(.subheadline)
                    .accessibilityElement(children: .combine)
                }
            }
        } else {
            HStack(spacing: 16) {
                ForEach(values, id: \.0) { name, value in
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(alignment: .firstTextBaseline) {
                            Text(name).font(.footnote).foregroundStyle(.secondary)
                            Spacer(minLength: 4)
                            Text("\(value)%").font(.footnote.weight(.semibold).monospacedDigit())
                        }
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                        Capsule().fill(Theme.field)
                            .overlay(alignment: .leading) {
                                GeometryReader { geo in
                                    Capsule().fill(accent)
                                        .frame(width: max(4, geo.size.width * CGFloat(min(max(value, 0), 100)) / 100))
                                }
                            }
                            .frame(height: 4)
                    }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(name)
                    .accessibilityValue("\(value) percent")
                }
            }
        }
    }

    // MARK: ask

    private var askCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            AskBox(text: $ask, quote: $quote, focused: $focused, prompt: "Ask your PC", accent: accent, alwaysShowsSend: true, send: sendAsk) { EmptyView() }
                .id("ask")
            if let reply = model.assistant.pcReply, !model.assistant.waitsForPC {
                Text(reply.text)
                    .font(.body)
                    .lineSpacing(3)
                    .foregroundStyle(reply.isError ? Theme.attention : Color.primary)
                    .textSelection(.enabled)
                    .padding(.horizontal, 4)
            }
        }
        .padding(.vertical, 4)
    }

    private func sendAsk() {
        let text = ask.trimmingCharacters(in: .whitespacesAndNewlines)
        guard connected, !text.isEmpty else { return }
        let about = quote
        ask = ""
        quote = nil
        focused = false
        Task { await model.assistant.submit(text, to: .pc, quote: about) }
    }

    // MARK: screen

    private var screenCard: some View {
        Card {
            HStack {
                Text("PC screen").font(.headline)
                Spacer()
                if pictureBusy {
                    ProgressView().frame(width: 44, height: 28)
                } else if link.picture != nil {
                    Button { Task { await refresh() } } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.body.weight(.semibold))
                            .foregroundStyle(accent)
                            .frame(width: 44, height: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(PressStyle())
                    .padding(.vertical, -8)
                    .accessibilityLabel("Refresh")
                }
            }
            if let picture = link.picture {
                Button { showViewer = true } label: {
                    Image(uiImage: picture)
                        .resizable()
                        .scaledToFit()
                        // The app switcher takes its picture while inactive: show none of the PC.
                        .opacity(scenePhase == .active ? 1 : 0)
                        .background(Theme.field)
                        .clipShape(RoundedRectangle(cornerRadius: Theme.control, style: .continuous))
                }
                .buttonStyle(.plain)
                .accessibilityLabel("PC screen")
                .accessibilityHint("Opens full screen")
            } else if link.state?.screen == false {
                Text("Screen viewing is off. Allow it on the PC, under Phone in its settings.")
                    .font(.subheadline).foregroundStyle(.secondary)
            } else {
                Button("Show the screen") { Task { await refresh() } }
                    .buttonStyle(QuietButtonStyle(fill: true))
                    .disabled(pictureBusy)
            }
            if let pictureError { Text(pictureError).font(.footnote).foregroundStyle(Theme.attention) }
        }
    }

    private func refresh() async {
        guard connected, !pictureBusy else { return }
        pictureBusy = true
        pictureError = nil
        defer { pictureBusy = false }
        do {
            try await link.refreshPicture()
        } catch {
            pictureError = (error as? LinkError)?.errorDescription ?? "Could not get the screen. Try again."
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
}

/// Stop at the bottom of a screen while something runs on the PC.
struct StopBar: View {
    let hold: () -> Void
    let stop: () -> Void

    var body: some View {
        VStack(spacing: 6) {
            StopButton(fill: true, hold: hold, stop: stop)
            Text("Hold for a hard stop").font(.footnote).foregroundStyle(.secondary)
        }
        .padding(.horizontal, Theme.margin)
        .padding(.top, 8)
        .padding(.bottom, 8)
        .bottomBar()
    }
}
