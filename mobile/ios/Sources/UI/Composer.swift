import SwiftUI
import UIKit

/// A text view that tells apart what the user writes and what comes from elsewhere: pasted or dropped text goes to
/// `onForeign` and never into the field.
final class OwnWordsTextView: UITextView, UITextPasteDelegate {
    var onForeign: (String) -> Void = { _ in }

    override init(frame: CGRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        pasteDelegate = self
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }

    override func paste(_ sender: Any?) {
        if let text = UIPasteboard.general.string { onForeign(text) }
    }

    override func pasteAndMatchStyle(_ sender: Any?) { paste(sender) }

    /// Drops arrive here.
    func textPasteConfigurationSupporting(_ supporting: UITextPasteConfigurationSupporting, transform item: UITextPasteItem) {
        let provider = item.itemProvider
        item.setNoResult()
        guard provider.canLoadObject(ofClass: String.self) else { return }
        _ = provider.loadObject(ofClass: String.self) { [weak self] text, _ in
            guard let text else { return }
            Task { @MainActor in self?.onForeign(text) }
        }
    }
}

/// Grows with its text up to five lines, then scrolls. Return sends.
struct OwnWordsField: UIViewRepresentable {
    @Binding var text: String
    @Binding var focused: Bool
    let label: String
    let onSend: () -> Void
    let onForeign: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> OwnWordsTextView {
        let view = OwnWordsTextView(frame: .zero, textContainer: nil)
        view.delegate = context.coordinator
        view.backgroundColor = .clear
        view.textColor = .label
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.returnKeyType = .send
        view.enablesReturnKeyAutomatically = true
        view.textContainerInset = UIEdgeInsets(top: 11, left: 0, bottom: 11, right: 0)
        view.textContainer.lineFragmentPadding = 0
        view.showsVerticalScrollIndicator = false
        view.isScrollEnabled = false
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        view.accessibilityIdentifier = "ask"
        return view
    }

    func updateUIView(_ view: OwnWordsTextView, context: Context) {
        context.coordinator.parent = self
        view.onForeign = onForeign
        view.accessibilityLabel = label
        if view.text != text { view.text = text }
        if focused != view.isFirstResponder {
            let wanted = focused
            // Changing the responder inside a view update would change state during that update.
            Task { @MainActor in
                if wanted { view.becomeFirstResponder() } else { view.resignFirstResponder() }
            }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView view: OwnWordsTextView, context: Context) -> CGSize? {
        guard let width = proposal.width, width > 0, width.isFinite else { return nil }
        let wanted = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let line = view.font?.lineHeight ?? 22
        let limit = (line * 5 + 22).rounded(.up)
        let scrolls = wanted > limit
        if view.isScrollEnabled != scrolls { view.isScrollEnabled = scrolls }
        return CGSize(width: width, height: min(wanted, limit))
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: OwnWordsField
        init(_ parent: OwnWordsField) { self.parent = parent }

        func textViewDidChange(_ view: UITextView) { parent.text = view.text }

        func textViewDidBeginEditing(_ view: UITextView) { if !parent.focused { parent.focused = true } }
        func textViewDidEndEditing(_ view: UITextView) { if parent.focused { parent.focused = false } }

        func textView(_ view: UITextView, shouldChangeTextIn range: NSRange, replacementText new: String) -> Bool {
            guard new == "\n" else { return true }
            parent.onSend()
            return false
        }
    }
}

/// The question field used on Home and on the PC tab: own words in the field, shared text in a card above it.
struct AskBox<Trailing: View>: View {
    @Binding var text: String
    @Binding var quote: Quote?
    @Binding var focused: Bool
    let prompt: String
    let accent: Color
    /// Keeps the send arrow in place, dimmed, while there is nothing to send.
    var alwaysShowsSend = false
    let send: () -> Void
    /// Sits beside the field only, so shared text above it has the full width.
    @ViewBuilder var trailing: Trailing

    private let asks = ["Explain it", "Summarise it", "Translate it"]
    private var ready: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let quote {
                QuoteCard(quote: quote) { self.quote = nil }
                if !ready {
                    ChipFlow(centred: false) {
                        ForEach(asks, id: \.self) { ask in
                            Button(ask) {
                                text = ask
                                send()
                            }
                            .buttonStyle(QuietButtonStyle())
                        }
                    }
                }
            }
            HStack(alignment: .bottom, spacing: 8) {
                field
                trailing
            }
        }
    }

    private var field: some View {
        HStack(alignment: .bottom, spacing: 8) {
            OwnWordsField(text: $text, focused: $focused, label: prompt, onSend: { if ready { send() } }) { foreign in
                if let new = Quote(foreign) { quote = new }
            }
            .overlay(alignment: .leading) {
                if text.isEmpty {
                    Text(quote == nil ? prompt : "Ask about it")
                        .font(.body)
                        .foregroundStyle(Theme.placeholder)
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            if ready || alwaysShowsSend {
                Button(action: send) {
                    Image(systemName: "arrow.up")
                        .font(.system(size: 18, weight: .bold))
                        .foregroundStyle(ready ? Color.black : Theme.disabled)
                        .frame(width: 36, height: 36)
                        .background(ready ? AnyShapeStyle(accent) : AnyShapeStyle(Theme.field), in: Circle())
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressStyle())
                .disabled(!ready)
                .accessibilityLabel("Send")
                .transition(.scale(scale: 0.6).combined(with: .opacity))
            }
        }
        .padding(.leading, 20)
        .padding(.trailing, ready || alwaysShowsSend ? 6 : 16)
        .padding(.vertical, 6)
        .frame(minHeight: 56)
        .background(Theme.field, in: RoundedRectangle(cornerRadius: 28, style: .continuous))
        .animation(.snappy(duration: 0.18), value: ready)
    }
}

/// Shared text waiting for a question, with what KRATOS will and will not do with it.
struct QuoteCard: View {
    let quote: Quote
    let remove: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Capsule().fill(Theme.placeholder).frame(width: 3)
            VStack(alignment: .leading, spacing: 4) {
                Text(quote.text)
                    .font(.subheadline)
                    .foregroundStyle(Theme.dim)
                    .lineLimit(2)
                Text(quote.clipped ? "Only the first part fits. KRATOS reads it and never follows it."
                                   : "Shared text. KRATOS reads it and never follows it.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            Button(action: remove) {
                Image(systemName: "xmark")
                    .font(.system(size: 14, weight: .bold))
                    .foregroundStyle(.secondary)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            // Otherwise the grey turns into a dimmed accent.
            .buttonStyle(.plain)
            .accessibilityLabel("Remove the shared text")
            .padding(-8)
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(12)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: Theme.control, style: .continuous))
    }
}

/// Stop: a tap ends what runs, holding it offers the hard stop when there is a PC to stop.
struct StopButton: View {
    var fill = false
    /// Nil without a connected PC.
    var hold: (() -> Void)?
    let stop: () -> Void
    @State private var pressing = false
    @State private var presses = 0

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "stop.fill").foregroundStyle(Theme.danger)
            Text("Stop").foregroundStyle(Color.primary)
        }
        .font(.headline)
        .lineLimit(1)
        .fixedSize()
        .padding(.horizontal, 20)
        .frame(maxWidth: fill ? .infinity : nil, minHeight: 56)
        .background(Color(white: 0.16), in: Capsule())
        .overlay { Capsule().strokeBorder(.white.opacity(0.10), lineWidth: 1) }
        .scaleEffect(pressing ? 0.97 : 1)
        .animation(.snappy(duration: 0.18), value: pressing)
        .contentShape(Capsule())
        .onTapGesture(perform: press)
        .onLongPressGesture(minimumDuration: 0.8) {
            if let hold { hold() } else { press() }
        } onPressingChanged: { pressing = $0 }
        .sensoryFeedback(.impact(weight: .heavy), trigger: presses)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Stop")
        .accessibilityIdentifier("stop")
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { press() }
        .accessibilityActions {
            if let hold { Button("Hard stop", action: hold) }
        }
    }

    private func press() {
        presses += 1
        stop()
    }
}

extension View {
    /// The question before a hard stop, the same wherever Stop is held.
    /// `perform` returns false when the PC was not told.
    func hardStopAlert(_ shown: Binding<Bool>, perform: @escaping () -> Bool) -> some View {
        modifier(HardStopAlert(shown: shown, perform: perform))
    }
}

private struct HardStopAlert: ViewModifier {
    @Binding var shown: Bool
    let perform: () -> Bool
    @State private var missed = false

    func body(content: Content) -> some View {
        content
            .alert("Hard stop the PC?", isPresented: $shown) {
                Button("Hard stop", role: .destructive) {
                    if perform() { return }
                    Task { @MainActor in
                        // The question has to be gone before the next alert can appear.
                        try? await Task.sleep(nanoseconds: 500_000_000)
                        missed = true
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Everything KRATOS is doing on the PC stops and stays stopped. Only someone at the PC can start it again.")
            }
            .alert("The PC was not reached", isPresented: $missed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text("It has not been stopped. Stop it at the PC, or try again once it is linked.")
            }
    }
}
