import SwiftUI

enum OrbPhase { case idle, listening, thinking, speaking

    var label: String {
        switch self {
        case .idle: return "Idle"
        case .listening: return "Listening"
        case .thinking: return "Thinking"
        case .speaking: return "Speaking"
        }
    }
}

/// One living particle sphere. Pauses for Reduce Motion, in the background, and when `frozen`.
struct OrbView: View {
    var phase: OrbPhase
    var accent: Color
    var frozen = false

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase

    private static let points: [SIMD3<Double>] = (0..<260).map { i in
        let n = 260.0
        let y = 1 - 2 * (Double(i) + 0.5) / n
        let r = (1 - y * y).squareRoot()
        let a = Double(i) * 2.399963229728653
        return SIMD3(cos(a) * r, y, sin(a) * r)
    }

    var body: some View {
        let paused = reduceMotion || frozen || scenePhase != .active
        TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: paused)) { tl in
            Canvas { ctx, size in
                draw(&ctx, size: size, t: paused ? 1.7 : tl.date.timeIntervalSinceReferenceDate)
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityElement()
        .accessibilityLabel("KRATOS, \(phase.label)")
    }

    private func draw(_ ctx: inout GraphicsContext, size: CGSize, t: Double) {
        let c = CGPoint(x: size.width / 2, y: size.height / 2)
        let base = min(size.width, size.height) / 2 * 0.58
        let params: (Double, Double, Double)
        switch phase {
        case .idle: params = (0.22, 0.025, 1.1)
        case .listening: params = (0.45, 0.06, 3.2)
        case .thinking: params = (1.5, 0.035, 2.0)
        case .speaking: params = (0.7, 0.07, 5.0)
        }
        let (speed, amp, rate) = params
        let breath = 1 + amp * sin(t * rate)
        let R = base * breath

        let glow = CGRect(x: c.x - R * 1.8, y: c.y - R * 1.8, width: R * 3.6, height: R * 3.6)
        ctx.fill(Path(ellipseIn: glow), with: .radialGradient(
            Gradient(colors: [accent.opacity(phase == .idle ? 0.22 : 0.34), .clear]),
            center: c, startRadius: 0, endRadius: R * 1.8))

        let ang = t * speed
        let ca = cos(ang), sa = sin(ang)
        ctx.blendMode = .plusLighter
        for p in Self.points {
            let x = p.x * ca + p.z * sa
            let z = -p.x * sa + p.z * ca
            var rr = R
            if phase == .speaking { rr *= 1 + 0.07 * sin(t * 9 + p.y * 6 + p.x * 4) }
            if phase == .listening { rr *= 1 + 0.03 * sin(t * 6 + p.y * 9) }
            let depth = (z + 1) / 2
            let s = 1.1 + 2.3 * depth
            let pt = CGPoint(x: c.x + x * rr, y: c.y + p.y * rr)
            ctx.fill(Path(ellipseIn: CGRect(x: pt.x - s / 2, y: pt.y - s / 2, width: s, height: s)),
                     with: .color(accent.opacity(0.12 + 0.88 * depth)))
        }
        ctx.blendMode = .normal

        if phase == .thinking {
            for k in 0..<2 {
                var rc = ctx
                rc.translateBy(x: c.x, y: c.y)
                rc.rotate(by: .radians(t * (1.3 + Double(k) * 0.5) + Double(k) * 1.2))
                rc.stroke(Path(ellipseIn: CGRect(x: -R * 1.28, y: -R * 0.42, width: R * 2.56, height: R * 0.84)),
                          with: .color(accent.opacity(0.35)), lineWidth: 1)
            }
        }
        if phase == .listening {
            let g = R * (1.22 + 0.06 * sin(t * 3.2))
            ctx.stroke(Path(ellipseIn: CGRect(x: c.x - g, y: c.y - g, width: g * 2, height: g * 2)),
                       with: .color(accent.opacity(0.28)), lineWidth: 1.5)
        }
    }
}
