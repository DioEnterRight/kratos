import SwiftUI

enum OrbPhase {
    case idle, listening, thinking, speaking

    /// The state word shown under the orb.
    var label: String {
        switch self {
        case .idle: return "Ready"
        case .listening: return "Listening"
        case .thinking: return "Thinking"
        case .speaking: return "Speaking"
        }
    }

    fileprivate var look: OrbLook {
        switch self {
        case .idle: return OrbLook(speed: 0.22, amp: 0.025, rate: 1.1, glow: 0.20, listen: 0, think: 0, speak: 0)
        case .listening: return OrbLook(speed: 0.45, amp: 0.05, rate: 3.2, glow: 0.34, listen: 1, think: 0, speak: 0)
        case .thinking: return OrbLook(speed: 1.4, amp: 0.035, rate: 2.0, glow: 0.30, listen: 0, think: 1, speak: 0)
        case .speaking: return OrbLook(speed: 0.7, amp: 0.06, rate: 5.0, glow: 0.34, listen: 0, think: 0, speak: 1)
        }
    }
}

private struct OrbLook {
    var speed, amp, rate, glow, listen, think, speak: Double

    mutating func ease(toward t: OrbLook, by k: Double) {
        speed += (t.speed - speed) * k
        amp += (t.amp - amp) * k
        rate += (t.rate - rate) * k
        glow += (t.glow - glow) * k
        listen += (t.listen - listen) * k
        think += (t.think - think) * k
        speak += (t.speak - speak) * k
    }
}

/// Integrates rotation and breathing so a state change bends the motion instead of jumping.
private final class OrbMotion {
    var look = OrbPhase.idle.look
    var angle = 0.6
    var beat = 1.7
    var clock = 0.0
    var level = 0.0
    private var last: Double?

    func advance(to now: Double, target: OrbLook, heard: Double) {
        let dt = min(max(now - (last ?? now), 0), 0.1)
        last = now
        look.ease(toward: target, by: 1 - exp(-dt * 6))
        // Fast attack, slower release, so syllables read as pulses.
        level += (heard - level) * (1 - exp(-dt * (heard > level ? 24 : 8)))
        angle += look.speed * dt
        beat += look.rate * dt
        clock += dt
    }

    func settle(_ target: OrbLook) {
        look = target
        level = 0
        last = nil
    }
}

/// One living particle sphere. Still for Reduce Motion, in the background and when `frozen`.
struct OrbView: View {
    var phase: OrbPhase
    var accent: Color
    var frozen = false
    var meter: AudioMeter? = nil

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @State private var motion = OrbMotion()

    private static func sphere(_ count: Int) -> [SIMD3<Double>] {
        (0..<count).map { i in
            let y = 1 - 2 * (Double(i) + 0.5) / Double(count)
            let r = (1 - y * y).squareRoot()
            let a = Double(i) * 2.399963229728653
            return SIMD3(cos(a) * r, y, sin(a) * r)
        }
    }

    private static let shell = sphere(360)
    /// A smaller shell turning the other way gives the sphere depth.
    private static let inner = sphere(120)

    var body: some View {
        let still = reduceMotion || frozen
        let target = phase.look
        TimelineView(.animation(minimumInterval: 1.0 / 30.0, paused: still || scenePhase != .active)) { timeline in
            Canvas { context, size in
                if still {
                    motion.settle(target)
                } else {
                    motion.advance(to: timeline.date.timeIntervalSinceReferenceDate, target: target,
                                   heard: Double(meter?.level ?? 0))
                }
                draw(&context, size: size)
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityElement()
        .accessibilityLabel("KRATOS orb")
        .accessibilityValue(phase.label)
    }

    private func draw(_ context: inout GraphicsContext, size: CGSize) {
        let m = motion.look
        let t = motion.clock
        let voice = motion.level * m.listen
        let centre = CGPoint(x: size.width / 2, y: size.height / 2)
        let half = min(size.width, size.height) / 2
        let radius = half * 0.62 * (1 + m.amp * sin(motion.beat) + 0.16 * voice)

        let glow = m.glow + 0.22 * voice
        context.fill(circle(centre, half), with: .radialGradient(
            Gradient(colors: [accent.opacity(glow), accent.opacity(glow * 0.35), .clear]),
            center: centre, startRadius: 0, endRadius: half))

        context.blendMode = .plusLighter
        let scale = max(half / 110, 0.85)
        dots(Self.inner, in: &context, centre: centre, radius: radius * 0.56, angle: -motion.angle * 1.6,
             scale: scale * 0.8, strength: 0.55, ripple: 0)
        dots(Self.shell, in: &context, centre: centre, radius: radius, angle: motion.angle,
             scale: scale, strength: 1, ripple: voice)

        // The reactor: a white-hot centre inside an accent bloom.
        let core = radius * (0.50 + 0.10 * voice)
        context.fill(circle(centre, core), with: .radialGradient(
            Gradient(colors: [accent.opacity(0.30 + glow * 0.4), accent.opacity(0.08), .clear]),
            center: centre, startRadius: 0, endRadius: core))
        let spark = radius * (0.17 + 0.06 * voice)
        context.fill(circle(centre, spark), with: .radialGradient(
            Gradient(colors: [.white.opacity(0.75), accent.opacity(0.45), .clear]),
            center: centre, startRadius: 0, endRadius: spark))
        context.blendMode = .normal

        if m.think > 0.01 {
            for k in 0..<2 {
                var ring = context
                ring.translateBy(x: centre.x, y: centre.y)
                ring.rotate(by: .radians(t * (1.3 + Double(k) * 0.5) + Double(k) * 1.2))
                ring.stroke(Path(ellipseIn: CGRect(x: -radius * 1.30, y: -radius * 0.42, width: radius * 2.6, height: radius * 0.84)),
                            with: .color(accent.opacity(0.45 * m.think)), lineWidth: 1)
            }
        }
        if m.listen > 0.01 {
            context.stroke(circle(centre, radius * (1.20 + 0.04 * sin(t * 3.2) + 0.14 * voice)),
                           with: .color(accent.opacity((0.30 + 0.35 * voice) * m.listen)), lineWidth: 1.5)
        }
    }

    private func circle(_ centre: CGPoint, _ radius: Double) -> Path {
        Path(ellipseIn: CGRect(x: centre.x - radius, y: centre.y - radius, width: radius * 2, height: radius * 2))
    }

    private func dots(_ points: [SIMD3<Double>], in context: inout GraphicsContext, centre: CGPoint, radius: Double,
                      angle: Double, scale: Double, strength: Double, ripple: Double) {
        let m = motion.look
        let t = motion.clock
        let ca = cos(angle), sa = sin(angle)
        // A fixed tilt so the poles are not dead centre top and bottom.
        let ct = cos(0.35), st = sin(0.35)
        for p in points {
            let x = p.x * ca + p.z * sa
            let z0 = -p.x * sa + p.z * ca
            let y = p.y * ct - z0 * st
            let z = p.y * st + z0 * ct
            var r = radius
            if m.speak > 0.01 { r *= 1 + 0.07 * m.speak * sin(t * 9 + p.y * 6 + p.x * 4) }
            if m.listen > 0.01 { r *= 1 + (0.03 * m.listen + 0.10 * ripple) * sin(t * 6 + p.y * 9) }
            let depth = (z + 1) / 2
            let dot = (0.9 + 2.2 * depth) * scale
            context.fill(Path(ellipseIn: CGRect(x: centre.x + x * r - dot / 2, y: centre.y + y * r - dot / 2, width: dot, height: dot)),
                         with: .color(accent.opacity((0.10 + 0.90 * depth * depth) * strength)))
        }
    }
}
