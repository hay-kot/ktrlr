import CoreGraphics
import Foundation

/// The coast after a finger lifts from a scroll drag: the speed decays like a UIScrollView's normal deceleration.
struct ScrollMomentum {
    /// Points per second.
    private(set) var velocity: CGFloat
    private static let decayPerMillisecond: CGFloat = 0.998
    private static let stopBelow: CGFloat = 25

    init(velocity: CGFloat) {
        self.velocity = abs(velocity) < Self.stopBelow ? 0 : velocity
    }

    var isMoving: Bool { velocity != 0 }

    /// The distance travelled in `seconds`; the speed drops until it stops.
    mutating func advance(seconds: TimeInterval) -> CGFloat {
        guard isMoving else { return 0 }
        let decay = pow(Self.decayPerMillisecond, CGFloat(seconds * 1000))
        // The integral of v0 * decay^t over the step.
        let distance = velocity * (decay - 1) / (1000 * log(Self.decayPerMillisecond))
        velocity *= decay
        if abs(velocity) < Self.stopBelow { velocity = 0 }
        return distance
    }

    mutating func stop() { velocity = 0 }

    /// A coast ends at the scrollback's ends. A program that takes the wheel has no ends the view can see (its scrollbar stays
    /// at offset 0), so there the coast runs until it decays.
    static func reachedEnd(appScrolls: Bool, atTop: Bool, atBottom: Bool) -> Bool {
        !appScrolls && (atTop || atBottom)
    }
}

/// Points of drag to whole lines, keeping the part of a line that is left over for the next call.
struct LineAccumulator {
    private var remainder: CGFloat = 0

    mutating func lines(adding points: CGFloat, lineHeight: CGFloat) -> Int {
        remainder += points
        let lines = Int((remainder / lineHeight).rounded(.towardZero))
        remainder -= CGFloat(lines) * lineHeight
        return lines
    }

    mutating func reset() { remainder = 0 }
}
