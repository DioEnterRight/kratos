import SwiftUI

/// What the core shows. Every state differs in shape and motion, not only in colour.
enum OrbPhase: Equatable {
    case idle, listening, thinking, speaking, working, stopped, offline

    /// The state word shown with the orb.
    var label: String {
        switch self {
        case .idle: return "Ready"
        case .listening: return "Listening"
        case .thinking: return "Thinking"
        case .speaking: return "Speaking"
        case .working: return "Working"
        case .stopped: return "Stopped"
        case .offline: return "PC offline"
        }
    }

    /// Something runs that Stop would end.
    var running: Bool { self == .thinking || self == .working || self == .speaking }

    fileprivate var look: OrbLook {
        switch self {
        case .idle: return OrbLook(speed: 0.10)
        case .listening: return OrbLook(speed: 0.18, active: [1, 0, 0, 0])
        case .thinking: return OrbLook(speed: 0.55, active: [0, 1, 0, 0])
        case .speaking: return OrbLook(speed: 0.20, active: [0, 0, 1, 0])
        case .working: return OrbLook(speed: 0.28, active: [0, 0, 0, 1])
        case .stopped: return OrbLook(speed: 0, rest: [1, 0])
        case .offline: return OrbLook(speed: 0, rest: [0, 1])
        }
    }
}

private struct OrbLook {
    var speed: Double
    /// listening, thinking, speaking, working
    var active = SIMD4<Double>(0, 0, 0, 0)
    /// stopped, offline
    var rest = SIMD2<Double>(0, 0)

    mutating func ease(toward t: OrbLook, by k: Double) {
        speed += (t.speed - speed) * k
        active += (t.active - active) * k
        rest += (t.rest - rest) * k
    }
}

/// Integrates the motion, so a state change bends it instead of jumping.
private final class OrbMotion {
    var look = OrbPhase.idle.look
    var clock = 7.3
    var spin = 0.8
    var level = 0.0
    private var last: Double?

    func advance(to now: Double, target: OrbLook, heard: Double) {
        let dt = min(max(now - (last ?? now), 0), 0.1)
        last = now
        look.ease(toward: target, by: 1 - exp(-dt * 6))
        // Fast attack, slower release, so syllables read as pulses.
        level += (heard - level) * (1 - exp(-dt * (heard > level ? 24 : 8)))
        spin += look.speed * dt
        clock += dt
    }

    /// The still frame for Reduce Motion.
    func settle(_ target: OrbLook, heard: Double) {
        look = target
        level = heard
        last = nil
    }
}

/// The living core. Still for Reduce Motion, in the background and when `frozen`.
struct OrbView: View {
    var phase: OrbPhase
    var accent: Color
    var frozen = false
    var meter: AudioMeter?

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @State private var motion = OrbMotion()
    /// Stopped and offline have no motion of their own: redraw only while they arrive.
    @State private var resting = false

    var body: some View {
        let still = reduceMotion || frozen
        let target = phase.look
        let pace = phase == .idle ? 1.0 / 24.0 : 1.0 / 40.0
        TimelineView(.animation(minimumInterval: pace, paused: still || resting || scenePhase != .active)) { timeline in
            GeometryReader { geo in
                Rectangle()
                    .fill(.black)
                    .colorEffect(shader(at: timeline.date, target: target, still: still, size: geo.size))
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .task(id: phase) {
            resting = false
            guard phase == .stopped || phase == .offline else { return }
            try? await Task.sleep(nanoseconds: 1_500_000_000)
            if !Task.isCancelled { resting = true }
        }
        .accessibilityElement()
        .accessibilityLabel("KRATOS")
        .accessibilityValue(phase.label)
    }

    private func shader(at date: Date, target: OrbLook, still: Bool, size: CGSize) -> Shader {
        let heard = Double(meter?.level ?? 0)
        if still {
            motion.settle(target, heard: heard)
        } else {
            motion.advance(to: date.timeIntervalSinceReferenceDate, target: target, heard: heard)
        }
        let a = motion.look.active, r = motion.look.rest
        return ShaderLibrary.kratosOrb(.float2(size), .float(motion.clock), .float(motion.spin), .float(motion.level),
                                       .color(accent), .float4(a.x, a.y, a.z, a.w), .float2(r.x, r.y))
    }
}
