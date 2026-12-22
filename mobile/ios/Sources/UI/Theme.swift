import SwiftUI

/// Shared tokens: near-black neutral surfaces, 4 pt spacing, 20 pt cards, 12 pt controls, pills fully round.
enum Theme {
    static let background = Color(red: 0.035, green: 0.037, blue: 0.043)
    static let surface = Color.white.opacity(0.06)
    static let field = Color.white.opacity(0.09)
    /// Placeholder text on a field still passes 4.5:1.
    static let placeholder = Color(white: 0.64)
    /// White on this passes 4.5:1.
    static let danger = Color(red: 0.80, green: 0.16, blue: 0.17)
    static let margin: CGFloat = 16
    static let card: CGFloat = 20
    static let control: CGFloat = 12
}

struct Card<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) { content }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.surface, in: RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: Theme.card, style: .continuous)
                    .strokeBorder(LinearGradient(colors: [.white.opacity(0.10), .clear], startPoint: .top, endPoint: .center), lineWidth: 1)
                    .allowsHitTesting(false)
            }
    }
}

/// The one accent-filled action on a screen. Black label: white on a light accent is unreadable.
struct PrimaryButtonStyle: ButtonStyle {
    var accent: Color
    var fill = false

    func makeBody(configuration: Configuration) -> some View {
        Chrome(configuration: configuration, accent: accent, fill: fill)
    }

    private struct Chrome: View {
        let configuration: ButtonStyleConfiguration
        let accent: Color
        let fill: Bool
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            configuration.label
                .font(.headline)
                .foregroundStyle(.black)
                .padding(.horizontal, 24)
                .padding(.vertical, 12)
                .frame(maxWidth: fill ? .infinity : nil, minHeight: 52)
                .background(accent, in: Capsule())
                .opacity(enabled ? 1 : 0.4)
                .scaleEffect(configuration.isPressed ? 0.97 : 1)
                .animation(.snappy(duration: 0.18), value: configuration.isPressed)
        }
    }
}

/// Quiet neutral pill, at least 44 pt tall.
struct QuietButtonStyle: ButtonStyle {
    var fill = false

    func makeBody(configuration: Configuration) -> some View {
        Chrome(configuration: configuration, fill: fill)
    }

    private struct Chrome: View {
        let configuration: ButtonStyleConfiguration
        let fill: Bool
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            configuration.label
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.primary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .frame(maxWidth: fill ? .infinity : nil, minHeight: 44)
                .background(Theme.field, in: Capsule())
                .opacity(enabled ? 1 : 0.4)
                .scaleEffect(configuration.isPressed ? 0.97 : 1)
                .animation(.snappy(duration: 0.18), value: configuration.isPressed)
        }
    }
}

/// Round icon buttons: feedback on touch down.
struct PressStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.92 : 1)
            .animation(.snappy(duration: 0.18), value: configuration.isPressed)
    }
}

/// Corner marks over the camera, showing where to hold the code.
struct ViewfinderCorners: Shape {
    func path(in rect: CGRect) -> Path {
        let arm = min(rect.width, rect.height) * 0.18
        var path = Path()
        for (corner, dx, dy) in [(CGPoint(x: rect.minX, y: rect.minY), 1.0, 1.0), (CGPoint(x: rect.maxX, y: rect.minY), -1.0, 1.0),
                                 (CGPoint(x: rect.minX, y: rect.maxY), 1.0, -1.0), (CGPoint(x: rect.maxX, y: rect.maxY), -1.0, -1.0)] {
            path.move(to: CGPoint(x: corner.x, y: corner.y + dy * arm))
            path.addLine(to: corner)
            path.addLine(to: CGPoint(x: corner.x + dx * arm, y: corner.y))
        }
        return path
    }
}
