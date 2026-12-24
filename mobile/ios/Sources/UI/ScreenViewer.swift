import SwiftUI
import UIKit

/// The PC screen, full size: pinch or double-tap to zoom, turn the phone for a wide view, Stop within reach.
struct ScreenViewer: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @State private var busy = false
    @State private var failure: String?
    @State private var confirmHard = false

    private var link: LinkManager { model.link }
    private var running: Bool {
        link.status == .connected && (link.state?.running == true || model.assistant.waitsForPC)
    }

    var body: some View {
        NavigationStack {
            Group {
                if let picture = link.picture {
                    ZoomableImage(image: picture).opacity(scenePhase == .active ? 1 : 0)
                } else {
                    Color.clear
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.black.ignoresSafeArea())
            .overlay(alignment: .top) {
                if let failure {
                    Text(failure).font(.footnote).foregroundStyle(Theme.attention).padding(Theme.margin)
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if running {
                    StopButton(hold: { confirmHard = true }) { model.assistant.stop() }
                        .padding(.vertical, 12)
                        .frame(maxWidth: .infinity)
                }
            }
            .navigationTitle(link.word)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    if busy {
                        ProgressView()
                    } else {
                        Button { Task { await refresh() } } label: { Image(systemName: "arrow.clockwise") }
                            .accessibilityLabel("Refresh")
                    }
                }
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
        .stopRingingButton()
        .tint(model.settings.accent.color)
        .hardStopAlert($confirmHard) { link.hardStop() }
        .preferredColorScheme(.dark)
        .onAppear { AppDelegate.allow(.allButUpsideDown) }
        .onDisappear { AppDelegate.allow(.portrait) }
    }

    private func refresh() async {
        guard !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            try await link.refreshPicture()
        } catch {
            failure = (error as? LinkError)?.errorDescription ?? "Could not get the screen. Try again."
        }
    }
}

struct ZoomableImage: UIViewRepresentable {
    let image: UIImage

    func makeUIView(context: Context) -> ZoomView { ZoomView(image: image) }
    func updateUIView(_ view: ZoomView, context: Context) { view.show(image) }
}

/// Fits the picture, keeps it centred while zooming, and double-tap switches between fitting and filling.
final class ZoomView: UIScrollView, UIScrollViewDelegate {
    private let picture = UIImageView()
    private var laidOut = CGSize.zero

    init(image: UIImage) {
        super.init(frame: .zero)
        delegate = self
        minimumZoomScale = 1
        maximumZoomScale = 8
        showsVerticalScrollIndicator = false
        showsHorizontalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        picture.image = image
        picture.isAccessibilityElement = true
        picture.accessibilityLabel = "PC screen"
        addSubview(picture)
        let twice = UITapGestureRecognizer(target: self, action: #selector(toggleZoom(_:)))
        twice.numberOfTapsRequired = 2
        addGestureRecognizer(twice)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }

    /// A refresh keeps the zoom unless the picture has another shape.
    func show(_ image: UIImage) {
        guard picture.image !== image else { return }
        let sameShape = picture.image?.size == image.size
        picture.image = image
        if !sameShape {
            laidOut = .zero
            setNeedsLayout()
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != laidOut, bounds.width > 0, let size = picture.image?.size, size.width > 0, size.height > 0 {
            // The Stop button comes and goes below the picture: what is being read stays where it is.
            let zoom = laidOut == .zero ? 1 : zoomScale
            let seen = CGPoint(x: (contentOffset.x + laidOut.width / 2) / max(contentSize.width, 1),
                               y: (contentOffset.y + laidOut.height / 2) / max(contentSize.height, 1))
            laidOut = bounds.size
            zoomScale = 1
            let fit = min(bounds.width / size.width, bounds.height / size.height)
            picture.frame = CGRect(x: 0, y: 0, width: size.width * fit, height: size.height * fit)
            contentSize = picture.frame.size
            if zoom > 1 {
                zoomScale = zoom
                centre()
                func offset(_ part: CGFloat, _ whole: CGFloat, _ room: CGFloat, _ inset: CGFloat) -> CGFloat {
                    min(max(part * whole - room / 2, -inset), max(whole - room, -inset))
                }
                contentOffset = CGPoint(x: offset(seen.x, contentSize.width, bounds.width, contentInset.left),
                                        y: offset(seen.y, contentSize.height, bounds.height, contentInset.top))
            }
        }
        centre()
    }

    private func centre() {
        contentInset = UIEdgeInsets(top: max((bounds.height - contentSize.height) / 2, 0), left: max((bounds.width - contentSize.width) / 2, 0),
                                    bottom: 0, right: 0)
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }
    func scrollViewDidZoom(_ scrollView: UIScrollView) { centre() }

    @objc private func toggleZoom(_ tap: UITapGestureRecognizer) {
        guard zoomScale <= 1.01 else { return setZoomScale(1, animated: true) }
        let fill = max(bounds.width / max(picture.bounds.width, 1), bounds.height / max(picture.bounds.height, 1), 2)
        let at = tap.location(in: picture)
        let size = CGSize(width: bounds.width / fill, height: bounds.height / fill)
        zoom(to: CGRect(x: at.x - size.width / 2, y: at.y - size.height / 2, width: size.width, height: size.height), animated: true)
    }
}
