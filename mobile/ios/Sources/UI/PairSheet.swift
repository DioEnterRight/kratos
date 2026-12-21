import AVFoundation
import SwiftUI

struct PairSheet: View {
    @Environment(AppModel.self) private var model
    @State private var pasted = ""
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Group {
                if let p = model.link.pendingPairing {
                    ConfirmPairView(link: p)
                } else {
                    scanner
                }
            }
            .background(Color.black.ignoresSafeArea())
            .navigationTitle("Pair a PC")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { close() } } }
        }
        .preferredColorScheme(.dark)
    }

    private func close() {
        model.link.pendingPairing = nil
        model.showPair = false
    }

    private var scanner: some View {
        VStack(spacing: 16) {
            Text("Open the pairing sheet on the PC and scan its QR code.")
                .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                .padding(.horizontal, 24)
            QRScannerView { code in
                if !model.handle(pasted: code) { error = "That QR code is not a KRATOS pairing code." }
            }
            .clipShape(RoundedRectangle(cornerRadius: 24, style: .continuous))
            .padding(.horizontal, 20)
            .frame(maxHeight: 340)
            VStack(spacing: 10) {
                TextField("…or paste the kratos:// link", text: $pasted)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .padding(12)
                    .background(Color.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                Button("Use link") {
                    if !model.handle(pasted: pasted) { error = "That is not a valid KRATOS pairing link." }
                }
                .buttonStyle(.bordered)
                .disabled(pasted.isEmpty)
                if let e = error { Text(e).font(.footnote).foregroundStyle(.orange) }
            }
            .padding(.horizontal, 20)
            Spacer(minLength: 0)
        }
        .padding(.top, 8)
    }
}

/// Shown for every pairing source (QR, pasted link, deep link). Nothing happens until the user confirms.
struct ConfirmPairView: View {
    @Environment(AppModel.self) private var model
    let link: PairingLink
    @State private var busy = false
    @State private var error: String?

    var body: some View {
        VStack(spacing: 18) {
            Spacer()
            Image(systemName: "desktopcomputer").font(.system(size: 52)).foregroundStyle(model.settings.accent.color)
            Text("Pair with “\(link.name)”?").font(.title2.weight(.semibold)).multilineTextAlignment(.center)
            Text("This iPhone will be able to ask the PC, see its screen and share the clipboard. The PC can run a few safe actions here. Only continue if you started this on your own PC.")
                .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
            Text(link.hosts.joined(separator: " · ") + " : \(link.port)")
                .font(.footnote.monospaced()).foregroundStyle(.tertiary)
            if let e = error { Text(e).font(.footnote).foregroundStyle(.orange).multilineTextAlignment(.center) }
            Spacer()
            Button {
                Task { await pair() }
            } label: {
                HStack { if busy { ProgressView() }; Text(busy ? "Pairing…" : "Pair") }
                    .frame(maxWidth: .infinity).padding(.vertical, 6)
            }
            .buttonStyle(.borderedProminent).controlSize(.large).disabled(busy)
            Button("Cancel", role: .cancel) { model.link.pendingPairing = nil; model.showPair = false }
                .disabled(busy)
        }
        .padding(24)
    }

    private func pair() async {
        busy = true
        error = nil
        do {
            try await model.link.pair(link)
            model.showPair = false
        } catch {
            self.error = (error as? LocalizedError)?.errorDescription ?? "Could not reach the PC. Same Wi-Fi? Is the pairing sheet still open?"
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
        guard !ProcessInfo.processInfo.arguments.contains("-demo") else { label.text = "Camera preview"; return }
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
