import AVFoundation
import SwiftUI
import UIKit

struct PairSheet: View {
    @Environment(AppModel.self) private var model
    @State private var pasted = ""
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Group {
                if let p = model.link.pendingPairing {
                    // A second link must not inherit the first one's progress or error.
                    ConfirmPairView(link: p).id(p.id)
                } else {
                    scanner
                }
            }
            .background(Theme.background.ignoresSafeArea())
            .navigationTitle("Pair a PC")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { model.showPair = false } } }
        }
        .preferredColorScheme(.dark)
    }

    private var scanner: some View {
        ScrollView {
            VStack(spacing: 16) {
                Text("On your PC, open KRATOS settings, choose Phone and show the code. Then point this camera at it.")
                    .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                QRScannerView { code in
                    if !model.handle(pasted: code) { error = "That is not a KRATOS pairing code." }
                }
                .frame(height: 280)
                .clipShape(RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
                .overlay {
                    ViewfinderCorners()
                        .stroke(model.settings.accent.color, style: StrokeStyle(lineWidth: 3, lineCap: .round, lineJoin: .round))
                        .frame(width: 184, height: 184)
                        .allowsHitTesting(false)
                }
                .accessibilityLabel("Camera, looking for the pairing code")
                TextField("Pairing link", text: $pasted, prompt: Text("Or paste the pairing link").foregroundStyle(Theme.placeholder))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .submitLabel(.go)
                    .onSubmit(usePasted)
                    .padding(.horizontal, 16)
                    .frame(minHeight: 48)
                    .background(Theme.field, in: RoundedRectangle(cornerRadius: Theme.control, style: .continuous))
                Button("Use link", action: usePasted)
                    .buttonStyle(QuietButtonStyle(fill: true))
                    .disabled(pasted.isEmpty)
                if let error { Text(error).font(.footnote).foregroundStyle(.orange).multilineTextAlignment(.center) }
            }
            .padding(Theme.margin)
        }
        .scrollDismissesKeyboard(.interactively)
    }

    private func usePasted() {
        guard !pasted.isEmpty else { return }
        error = model.handle(pasted: pasted) ? nil : "That link is not a KRATOS pairing link. Copy it again on the PC."
    }
}

/// Shown for every pairing source (QR, pasted link, deep link). Nothing happens until the user confirms.
struct ConfirmPairView: View {
    @Environment(AppModel.self) private var model
    let link: PairingLink
    @State private var busy = false
    @State private var error: String?
    @State private var pairing: Task<Void, Never>?

    var body: some View {
        ScrollView {
            VStack(spacing: 16) {
                Image(systemName: "desktopcomputer")
                    .font(.system(size: 56, weight: .light))
                    .foregroundStyle(model.settings.accent.color)
                    .padding(.top, 32)
                    .accessibilityHidden(true)
                Text("Pair with \(link.name)?")
                    .font(.title2.weight(.semibold))
                    .multilineTextAlignment(.center)
                    .accessibilityAddTraits(.isHeader)
                // Above the fold, also in large text.
                if let old = model.link.pc {
                    Text("This replaces the pairing with \(old.name).")
                        .font(.footnote)
                        .foregroundStyle(.orange)
                        .multilineTextAlignment(.center)
                }
                VStack(alignment: .leading, spacing: 12) {
                    point("bubble.left.and.text.bubble.right", "This iPhone can ask the PC, see its screen and share the clipboard.")
                    point("iphone", "The PC can do a few safe things here, like a timer or the torch. You can switch each one off.")
                    point("lock", "Only continue if this is your own PC and you just asked for the code.")
                }
                Text((link.hosts.count == 1 ? "Address " : "Addresses ") + link.hosts.joined(separator: ", "))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                if let error { Text(error).font(.subheadline).foregroundStyle(.orange).multilineTextAlignment(.center) }
            }
            .padding(.horizontal, 24)
            .padding(.bottom, 16)
        }
        .safeAreaInset(edge: .bottom) {
            Button {
                pairing = Task { await pair() }
            } label: {
                HStack(spacing: 8) {
                    if busy { ProgressView().tint(.black) }
                    Text(busy ? "Pairing" : "Pair")
                }
            }
            .buttonStyle(PrimaryButtonStyle(accent: model.settings.accent.color, fill: true))
            .disabled(busy)
            .accessibilityIdentifier("confirmPair")
            .padding(.horizontal, 24)
            .padding(.vertical, 12)
            .background(Theme.background)
        }
        // Cancel, a swipe down or a newer link: nothing may be paired behind the user's back.
        .onDisappear { pairing?.cancel() }
    }

    private func point(_ symbol: String, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: symbol)
                .font(.body)
                .frame(width: 28)
                .foregroundStyle(model.settings.accent.color)
                .accessibilityHidden(true)
            Text(text).font(.subheadline)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func pair() async {
        busy = true
        error = nil
        let haptic = UINotificationFeedbackGenerator()
        do {
            try await model.link.pair(link)
            haptic.notificationOccurred(.success)
            model.showPair = false
        } catch is CancellationError {
        } catch let failure as LinkError where failure != .timeout && failure != .closed {
            haptic.notificationOccurred(.error)
            error = failure.errorDescription
        } catch {
            haptic.notificationOccurred(.error)
            self.error = "Could not reach the PC. Check both are on the same Wi-Fi, KRATOS may use the local network, and the code is still showing."
        }
        busy = false
    }
}

struct QRScannerView: UIViewControllerRepresentable {
    var onCode: (String) -> Void

    func makeUIViewController(context: Context) -> ScannerController {
        let c = ScannerController()
        c.onCode = onCode
        return c
    }

    func updateUIViewController(_ c: ScannerController, context: Context) { c.onCode = onCode }
}

final class ScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: (String) -> Void = { _ in }
    private let session = AVCaptureSession()
    private var preview: AVCaptureVideoPreviewLayer?
    private let label = UILabel()
    private var fired = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = UIColor(white: 0.08, alpha: 1)
        label.textColor = .secondaryLabel
        label.font = .preferredFont(forTextStyle: .subheadline)
        label.numberOfLines = 0
        label.textAlignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 20),
            label.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -20),
        ])
        guard !ProcessInfo.processInfo.arguments.contains("-demo") else { label.text = "Camera"; return }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: configure()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { ok in
                DispatchQueue.main.async { ok ? self.configure() : self.deny() }
            }
        default: deny()
        }
    }

    private func deny() { label.text = "Camera access is off. Allow it in Settings, or paste the link below." }

    private func configure() {
        guard let dev = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: dev),
              session.canAddInput(input) else { label.text = "No camera available. Paste the link below."; return }
        session.addInput(input)
        let out = AVCaptureMetadataOutput()
        guard session.canAddOutput(out) else { return }
        session.addOutput(out)
        out.setMetadataObjectsDelegate(self, queue: .main)
        out.metadataObjectTypes = [.qr]
        let p = AVCaptureVideoPreviewLayer(session: session)
        p.videoGravity = .resizeAspectFill
        view.layer.insertSublayer(p, at: 0)
        preview = p
        label.isHidden = true
        DispatchQueue.global(qos: .userInitiated).async { [session] in session.startRunning() }
    }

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
