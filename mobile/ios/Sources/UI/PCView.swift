import SwiftUI

struct PCView: View {
    @Environment(AppModel.self) private var model
    @State private var ask = ""
    @State private var screen: UIImage?
    @State private var screenBusy = false
    @State private var screenError: String?
    @State private var note: String?
    @State private var confirmHard = false
    @FocusState private var focused: Bool

    private var link: LinkManager { model.link }
    private var connected: Bool { link.status == .connected }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            ScrollView {
                VStack(spacing: 16) {
                    if link.pc == nil {
                        empty
                    } else {
                        statusCard
                        if let s = link.state { stateCard(s) }
                        askCard
                        stopCard
                        screenCard
                        clipCard
                    }
                }
                .padding(20)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .onAppear { if model.demo, screen == nil { screen = Self.demoScreen() } }
        .alert("Hard stop the PC?", isPresented: $confirmHard) {
            Button("Hard stop", role: .destructive) { link.hardStop() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("This latches the PC's hard stop. Only the PC itself can release it; this phone cannot.")
        }
    }

    // MARK: pieces

    private var empty: some View {
        VStack(spacing: 14) {
            Image(systemName: "desktopcomputer").font(.system(size: 44)).foregroundStyle(.secondary)
            Text("No PC linked").font(.title3.weight(.semibold))
            Text("Pair once to ask the PC from here, see its screen and move the clipboard. KRATOS keeps working on this phone without it.")
                .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
            Button("Pair a PC") { model.showPair = true }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
        }
        .padding(.top, 60)
        .padding(.horizontal, 12)
    }

    private var statusCard: some View {
        Card {
            HStack(spacing: 12) {
                Circle().fill(statusColor).frame(width: 10, height: 10)
                VStack(alignment: .leading, spacing: 2) {
                    Text(link.pc?.name ?? "PC").font(.headline)
                    Text(statusText).font(.subheadline).foregroundStyle(.secondary)
                }
                Spacer()
                if !connected {
                    Button("Retry") { link.nudge() }.buttonStyle(.bordered)
                }
            }
            Text("iOS pauses the link when KRATOS is in the background. It reconnects when you open the app.")
                .font(.caption).foregroundStyle(.tertiary)
        }
        .accessibilityElement(children: .combine)
    }

    private var statusColor: Color {
        switch link.status {
        case .connected: return .green
        case .connecting: return .yellow
        default: return .red
        }
    }

    private var statusText: String {
        switch link.status {
        case .connected: return "Linked"
        case .connecting: return "Connecting…"
        case .offline(let why): return why
        case .unpaired: return "Not paired"
        }
    }

    private func stateCard(_ s: PCState) -> some View {
        Card {
            HStack {
                stat("Mode", s.halted ? "halted" : s.mode)
                stat("CPU", "\(s.cpu)%")
                stat("RAM", "\(s.ram)%")
            }
            if !s.brain.isEmpty { Text("Brain: \(s.brain)").font(.footnote).foregroundStyle(.secondary) }
            if s.halted {
                Label("Hard stop is on. Release it at the PC.", systemImage: "hand.raised.fill")
                    .font(.subheadline).foregroundStyle(.red)
            }
            if let p = s.pending {
                VStack(alignment: .leading, spacing: 4) {
                    Label("Approve on the PC", systemImage: "exclamationmark.shield.fill")
                        .font(.subheadline.weight(.semibold)).foregroundStyle(.orange)
                    Text(p).font(.callout)
                }
            }
        }
    }

    private func stat(_ k: String, _ v: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(k.uppercased()).font(.caption2.weight(.semibold)).foregroundStyle(.secondary)
            Text(v).font(.title3.weight(.semibold).monospacedDigit())
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var askCard: some View {
        Card {
            Text("Ask the PC").font(.headline)
            HStack(spacing: 10) {
                TextField("open chrome", text: $ask)
                    .focused($focused)
                    .submitLabel(.send)
                    .onSubmit(sendAsk)
                    .padding(.horizontal, 14).padding(.vertical, 11)
                    .background(Color.white.opacity(0.08), in: Capsule())
                Button(action: sendAsk) {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 34))
                }
                .disabled(!connected || ask.trimmingCharacters(in: .whitespaces).isEmpty || model.assistant.busy)
                .accessibilityLabel("Send to PC")
            }
            if let r = model.assistant.pcReply {
                Text(r.text).font(.callout).foregroundStyle(r.isError ? Color.orange : Color.primary)
            } else if !connected {
                Text("The PC is not connected.").font(.footnote).foregroundStyle(.secondary)
            }
        }
    }

    private var stopCard: some View {
        VStack(spacing: 6) {
            Label("STOP", systemImage: "stop.fill")
                .font(.headline)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 16)
                .background(Color.red.opacity(connected ? 0.9 : 0.35), in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                .foregroundStyle(.white)
                .contentShape(Rectangle())
                .onTapGesture { if connected { link.cancel() } }
                .onLongPressGesture(minimumDuration: 0.8) { if connected { confirmHard = true } }
                .accessibilityElement()
                .accessibilityLabel("Stop")
                .accessibilityHint("Tap stops the running task. Touch and hold for a hard stop.")
                .accessibilityAddTraits(.isButton)
            Text("Tap: stop the task. Hold: hard stop, only the PC can release it.")
                .font(.caption).foregroundStyle(.tertiary)
        }
    }

    private var screenCard: some View {
        Card {
            HStack {
                Text("PC screen").font(.headline)
                Spacer()
                if screenBusy { ProgressView() }
            }
            Group {
                if let screen {
                    Image(uiImage: screen).resizable().scaledToFit()
                        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                } else {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(Color.white.opacity(0.05))
                        .frame(height: 140)
                        .overlay(Text(connected ? "Tap to look" : "Not connected").font(.subheadline).foregroundStyle(.secondary))
                }
            }
            .onTapGesture { Task { await refreshScreen() } }
            .accessibilityAddTraits(.isButton)
            .accessibilityLabel("PC screen. Tap to refresh.")
            if let e = screenError { Text(e).font(.footnote).foregroundStyle(.orange) }
        }
    }

    private var clipCard: some View {
        Card {
            Text("Clipboard").font(.headline)
            HStack(spacing: 10) {
                Button { Task { await sendClip() } } label: { Label("Send to PC", systemImage: "arrow.up.doc") }
                    .buttonStyle(.bordered).disabled(!connected)
                Button { Task { await getClip() } } label: { Label("Get from PC", systemImage: "arrow.down.doc") }
                    .buttonStyle(.bordered).disabled(!connected)
            }
            if let n = note { Text(n).font(.footnote).foregroundStyle(.secondary) }
        }
    }

    // MARK: actions

    private func sendAsk() {
        let t = ask
        ask = ""
        focused = false
        Task { await model.assistant.submit(t, to: .pc) }
    }

    private func refreshScreen() async {
        guard connected, !screenBusy else { return }
        screenBusy = true
        screenError = nil
        defer { screenBusy = false }
        do { screen = try await link.screen() } catch LinkError.server(let c) where c == "screen_off" {
            screenError = "The PC screen is off or locked."
        } catch {
            screenError = (error as? LocalizedError)?.errorDescription ?? "Could not get the screen."
        }
    }

    private func sendClip() async {
        guard let t = UIPasteboard.general.string, !t.isEmpty else { note = "This phone's clipboard is empty."; return }
        do { try await link.clipSet(t); note = "Sent to the PC clipboard." } catch { note = "Could not send." }
    }

    private func getClip() async {
        do {
            let t = try await link.clipGet()
            UIPasteboard.general.string = t
            note = t.isEmpty ? "The PC clipboard is empty." : "Copied from the PC."
        } catch { note = "Could not read the PC clipboard." }
    }

    static func demoScreen() -> UIImage {
        let size = CGSize(width: 640, height: 360)
        return UIGraphicsImageRenderer(size: size).image { r in
            let cg = r.cgContext
            let colors = [UIColor(red: 0.05, green: 0.12, blue: 0.2, alpha: 1).cgColor, UIColor(red: 0.02, green: 0.04, blue: 0.08, alpha: 1).cgColor] as CFArray
            if let g = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(), colors: colors, locations: [0, 1]) {
                cg.drawLinearGradient(g, start: .zero, end: CGPoint(x: size.width, y: size.height), options: [])
            }
            UIColor(white: 1, alpha: 0.12).setFill()
            cg.fill(CGRect(x: 0, y: 330, width: 640, height: 30))
            UIColor(white: 1, alpha: 0.18).setFill()
            UIBezierPath(roundedRect: CGRect(x: 60, y: 50, width: 360, height: 220), cornerRadius: 10).fill()
            ("PC screen (demo)" as NSString).draw(at: CGPoint(x: 80, y: 70), withAttributes: [.foregroundColor: UIColor.white, .font: UIFont.systemFont(ofSize: 22, weight: .semibold)])
        }
    }
}
