import AVFoundation
import SwiftUI
import UIKit

struct PairSheet: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        NavigationStack {
            Group {
                if let p = model.link.pendingPairing {
                    // A second link must not inherit what was read or scrolled for the first.
                    ConfirmPairView(link: p).id(p.id)
                } else {
                    ScanView()
                }
            }
            .background(Theme.background.ignoresSafeArea())
            .navigationTitle("Pair a PC")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { model.cancelPairing() } } }
        }
        .stopRingingButton()
        .preferredColorScheme(.dark)
        // While pairing runs, Cancel is the way out: it takes effect at once, a swipe only after its animation.
        .interactiveDismissDisabled(model.pairBusy)
    }
}

/// Scan the code, or paste its link when there is no camera to use.
private struct ScanView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @State private var camera = CameraState.starting
    @State private var pasted = ""
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(spacing: 16) {
                Text("On your PC, open KRATOS settings, choose Phone and show the code.")
                    .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                finder
                TextField("Pairing link", text: $pasted, prompt: Text("Or paste the pairing link").foregroundStyle(Theme.placeholder))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .submitLabel(.go)
                    .onSubmit(usePasted)
                    .padding(.horizontal, 20)
                    .frame(minHeight: 56)
                    .background(Theme.field, in: Capsule())
                Button("Use link", action: usePasted)
                    .buttonStyle(QuietButtonStyle(fill: true))
                    .disabled(pasted.isEmpty)
                if let error = error ?? model.linkProblem { Text(error).font(.footnote).foregroundStyle(Theme.attention).multilineTextAlignment(.center) }
            }
            .padding(Theme.margin)
        }
        .scrollDismissesKeyboard(.interactively)
        .fadedEdges(bottom: false)
        .onAppear(perform: check)
        // Back from Settings, where the camera may have been allowed.
        .onChange(of: scenePhase) { _, phase in if phase == .active { check() } }
    }

    @ViewBuilder private var finder: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.card, style: .continuous)
        switch camera {
        case .starting, .running:
            ZStack {
                Color(white: 0.08)
                if camera == .running {
                    QRScannerView { code in
                        if !model.handle(pasted: code) { error = "That is not a KRATOS pairing code." }
                    } onFail: { camera = .missing }
                }
                ViewfinderCorners()
                    .stroke(model.settings.accent.color, style: StrokeStyle(lineWidth: 3, lineCap: .round, lineJoin: .round))
                    .frame(width: 184, height: 184)
                    .allowsHitTesting(false)
            }
            .frame(height: 280)
            .clipShape(shape)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Camera, looking for the pairing code")
        case .denied:
            notice("Camera access is off", "Allow it in Settings to scan the code, or paste the pairing link below.") {
                Button("Open Settings") {
                    if let u = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(u) }
                }
                .buttonStyle(QuietButtonStyle())
                .padding(.top, 4)
            }
        case .missing:
            notice("No camera to use", "Paste the pairing link below instead.") { EmptyView() }
        }
    }

    private func notice<Extra: View>(_ title: String, _ text: String, @ViewBuilder extra: () -> Extra) -> some View {
        VStack(spacing: 8) {
            Image(systemName: "camera.fill").font(.system(size: 32)).foregroundStyle(.secondary).padding(.bottom, 4).accessibilityHidden(true)
            Text(title).font(.headline)
            Text(text).font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
            extra()
        }
        .padding(24)
        .frame(maxWidth: .infinity, minHeight: 280)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
    }

    private func check() {
        #if DEBUG
        if model.demo {
            camera = model.demoScene == .denied ? .denied : .starting
            return
        }
        #endif
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            if camera != .missing { camera = .running }
        case .notDetermined:
            Task { camera = await AVCaptureDevice.requestAccess(for: .video) ? .running : .denied }
        default:
            camera = .denied
        }
    }

    private func usePasted() {
        guard !pasted.isEmpty else { return }
        error = model.handle(pasted: pasted) ? nil : "That is not a KRATOS pairing link. Copy it again on the PC."
    }
}

private enum CameraState { case starting, running, denied, missing }

/// Shown for every pairing source (QR, pasted link, deep link). Nothing happens until the user confirms.
struct ConfirmPairView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var typeSize
    let link: PairingLink
    @State private var readToEnd = false

    private static let abilities = [
        ("bell", "Show notifications and read messages aloud"),
        ("timer", "Ring, set timers and alarms"),
        ("flashlight.on.fill", "Use the torch and read the battery level"),
        ("phone", "Start calls (you press Call)"),
        ("doc.on.clipboard", "Open links and use the clipboard. These start switched off."),
    ]

    /// The same address and name as the PC this phone already knows.
    private var again: Bool {
        guard let pc = model.link.pc else { return false }
        return pc.name == link.name && !Set(pc.hosts).isDisjoint(with: link.hosts)
    }

    /// At large text the warning and the list do not fit one screen, so they are scrolled through first.
    private var canPair: Bool { readToEnd || typeSize < .xxLarge }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    Label {
                        Text("Only continue if this is your PC").font(.headline)
                    } icon: {
                        Image(systemName: "exclamationmark.triangle.fill")
                    }
                    .foregroundStyle(Theme.attention)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(link.name).font(.title.weight(.semibold)).accessibilityAddTraits(.isHeader)
                        Text(link.hosts.joined(separator: ", ")).font(.subheadline).foregroundStyle(.secondary)
                    }
                    if again {
                        Text("You are already paired with this PC. Pairing again renews the link.").font(.subheadline)
                    } else if let old = model.link.pc {
                        Text("This replaces the pairing with \(old.name).").font(.subheadline).foregroundStyle(Theme.attention)
                    }
                    Card {
                        Text("Your phone will be able to:").font(.headline)
                        ForEach(Self.abilities, id: \.1) { symbol, text in
                            HStack(alignment: .firstTextBaseline, spacing: 12) {
                                Image(systemName: symbol)
                                    .font(.subheadline)
                                    .foregroundStyle(model.settings.accent.color)
                                    .frame(width: 24)
                                    .accessibilityHidden(true)
                                Text(text).font(.subheadline)
                            }
                        }
                        Text("You can switch each one off.").font(.subheadline).foregroundStyle(.secondary)
                    }
                    Text("From here you can ask your PC, see its screen and stop it. You can unpair at any time.")
                        .font(.subheadline).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.top, 16)
                .padding(.bottom, 28)
                .onGeometryChange(for: Bool.self) { proxy in
                    // The scroll view's visible bounds, seen from the text: has its end come into view?
                    guard let seen = proxy.bounds(of: .scrollView(axis: .vertical)) else { return false }
                    return seen.maxY >= proxy.size.height - 40
                } action: { if $0 { readToEnd = true } }
            }
            .fadedEdges(bottom: false)
            VStack(spacing: 8) {
                if let error = model.pairError {
                    Text(error).font(.subheadline).foregroundStyle(Theme.attention).multilineTextAlignment(.center)
                } else if !canPair {
                    Text("Scroll to the end to continue").font(.footnote).foregroundStyle(.secondary)
                }
                Button { model.pair(link) } label: {
                    HStack(spacing: 8) {
                        if model.pairBusy { ProgressView() }
                        Text(model.pairBusy ? "Pairing" : "Pair")
                    }
                }
                .buttonStyle(PrimaryButtonStyle(accent: model.settings.accent.color, fill: true))
                .disabled(model.pairBusy || !canPair)
                .accessibilityIdentifier("confirmPair")
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .bottomBar()
        }
    }
}

struct QRScannerView: UIViewControllerRepresentable {
    var onCode: (String) -> Void
    var onFail: () -> Void

    func makeUIViewController(context: Context) -> ScannerController {
        let c = ScannerController()
        c.onCode = onCode
        c.onFail = onFail
        return c
    }

    func updateUIViewController(_ c: ScannerController, context: Context) {
        c.onCode = onCode
        c.onFail = onFail
    }
}

/// Runs only once camera access is allowed.
final class ScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: (String) -> Void = { _ in }
    var onFail: () -> Void = {}
    private let session = AVCaptureSession()
    private var preview: AVCaptureVideoPreviewLayer?
    private var fired = false

    override func viewDidLoad() {
        super.viewDidLoad()
        guard let dev = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: dev),
              session.canAddInput(input) else { return fail() }
        session.addInput(input)
        let out = AVCaptureMetadataOutput()
        guard session.canAddOutput(out) else { return fail() }
        session.addOutput(out)
        out.setMetadataObjectsDelegate(self, queue: .main)
        out.metadataObjectTypes = [.qr]
        let p = AVCaptureVideoPreviewLayer(session: session)
        p.videoGravity = .resizeAspectFill
        view.layer.insertSublayer(p, at: 0)
        preview = p
        DispatchQueue.global(qos: .userInitiated).async { [session] in session.startRunning() }
    }

    /// Not during the update that created this controller.
    private func fail() { DispatchQueue.main.async { self.onFail() } }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        let s = session
        DispatchQueue.global(qos: .userInitiated).async { if s.isRunning { s.stopRunning() } }
    }

    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
        guard !fired, let s = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue else { return }
        fired = true
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        onCode(s)
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { self.fired = false }
    }
}
