import SwiftUI

/// Shared tokens: near-black neutral surfaces, 4 pt spacing, 20 pt cards, 12 pt controls, pills fully round.
enum Theme {
    static let background = Color(red: 0.035, green: 0.037, blue: 0.043)
    static let surface = Color.white.opacity(0.06)
    static let field = Color.white.opacity(0.10)
    /// The user's own words: dimmer than the answers, still above 7:1.
    static let dim = Color(white: 0.72)
    /// Placeholder text on a field still passes 4.5:1.
    static let placeholder = Color(white: 0.64)
    /// A disabled label passes 3:1 on every surface here.
    static let disabled = Color(white: 0.50)
    static let danger = Color(hex: 0xFF6B66)
    static let attention = Color(hex: 0xFFB340)
    static let success = Color(hex: 0x30D158)
    static let margin: CGFloat = 16
    static let card: CGFloat = 20
    static let control: CGFloat = 12
}

struct Card<Content: View>: View {
    var outline: Color?
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) { content }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.surface, in: RoundedRectangle(cornerRadius: Theme.card, style: .continuous))
            .overlay {
                let shape = RoundedRectangle(cornerRadius: Theme.card, style: .continuous)
                if let outline {
                    shape.strokeBorder(outline.opacity(0.7), lineWidth: 1).allowsHitTesting(false)
                } else {
                    shape.strokeBorder(LinearGradient(colors: [.white.opacity(0.10), .clear], startPoint: .top, endPoint: .center), lineWidth: 1)
                        .allowsHitTesting(false)
                }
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
                .multilineTextAlignment(.center)
                .foregroundStyle(enabled ? Color.black : Theme.disabled)
                .padding(.horizontal, 24)
                .padding(.vertical, 12)
                .frame(maxWidth: fill ? .infinity : nil, minHeight: 52)
                .background(enabled ? AnyShapeStyle(accent) : AnyShapeStyle(Theme.field), in: Capsule())
                .contentShape(Capsule())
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
                .foregroundStyle(enabled ? Color.primary : Theme.disabled)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .frame(maxWidth: fill ? .infinity : nil, minHeight: 44)
                .background(Theme.field, in: Capsule())
                .contentShape(Capsule())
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

/// Lays chips out in centred or leading rows. A chip never leaves the row: it wraps its own text instead.
struct ChipFlow: Layout {
    var spacing: CGFloat = 8
    var centred = true

    private struct Row {
        var items: [(index: Int, size: CGSize)] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func rows(_ subviews: Subviews, width: CGFloat) -> [Row] {
        var rows = [Row()]
        for i in subviews.indices {
            let ideal = subviews[i].sizeThatFits(.unspecified)
            let size = ideal.width <= width ? ideal : subviews[i].sizeThatFits(ProposedViewSize(width: width, height: nil))
            let gap = rows[rows.count - 1].items.isEmpty ? 0 : spacing
            if !rows[rows.count - 1].items.isEmpty, rows[rows.count - 1].width + gap + size.width > width { rows.append(Row()) }
            let lead = rows[rows.count - 1].items.isEmpty ? 0 : spacing
            rows[rows.count - 1].items.append((i, size))
            rows[rows.count - 1].width += lead + size.width
            rows[rows.count - 1].height = max(rows[rows.count - 1].height, size.height)
        }
        return rows
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? .infinity
        let rows = self.rows(subviews, width: width)
        let height = rows.map(\.height).reduce(0, +) + spacing * CGFloat(rows.count - 1)
        return CGSize(width: width.isFinite ? width : rows.map(\.width).max() ?? 0, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in rows(subviews, width: bounds.width) {
            var x = bounds.minX + (centred ? (bounds.width - row.width) / 2 : 0)
            for item in row.items {
                subviews[item.index].place(at: CGPoint(x: x, y: y + (row.height - item.size.height) / 2),
                                           proposal: ProposedViewSize(item.size))
                x += item.size.width + spacing
            }
            y += row.height + spacing
        }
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

/// The solid bottom of a screen: what scrolls under it fades out instead of being cut.
struct BottomBar: ViewModifier {
    func body(content: Content) -> some View {
        content.background(alignment: .top) {
            VStack(spacing: 0) {
                LinearGradient(colors: [Theme.background.opacity(0), Theme.background], startPoint: .top, endPoint: .bottom)
                    .frame(height: 28)
                Theme.background
            }
            .padding(.top, -28)
            .ignoresSafeArea(edges: .bottom)
            .allowsHitTesting(false)
        }
    }
}

/// A text button in a settings list. Its disabled label keeps 3:1; the system would dim it once more.
struct RowButtonStyle: ButtonStyle {
    var color: Color

    func makeBody(configuration: Configuration) -> some View { Chrome(configuration: configuration, color: color) }

    private struct Chrome: View {
        let configuration: ButtonStyleConfiguration
        let color: Color
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            configuration.label
                .foregroundStyle(enabled ? color : Theme.disabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .opacity(configuration.isPressed ? 0.6 : 1)
        }
    }
}

/// Fades what scrolls under the title and the tab bar instead of cutting it. The bars take the page's own colour.
struct FadedEdges: ViewModifier {
    var bottom = true

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) { edge(12, from: .top) }
            .overlay(alignment: .bottom) { if bottom { edge(28, from: .bottom) } }
            .toolbarBackground(Theme.background, for: .navigationBar)
            .toolbarBackground(Theme.background, for: .tabBar)
    }

    private func edge(_ height: CGFloat, from side: UnitPoint) -> some View {
        LinearGradient(colors: [Theme.background, Theme.background.opacity(0)], startPoint: side, endPoint: side == .top ? .bottom : .top)
            .frame(height: height)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

extension View {
    func bottomBar() -> some View { modifier(BottomBar()) }
    func fadedEdges(bottom: Bool = true) -> some View { modifier(FadedEdges(bottom: bottom)) }
}
