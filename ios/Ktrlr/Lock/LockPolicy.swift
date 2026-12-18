import Foundation

/// How long the app may stay in the background before it asks for Face ID, Touch ID or the passcode again.
enum LockAfter: String, CaseIterable, Identifiable, Sendable {
    case immediately
    case oneMinute
    case fiveMinutes
    case fifteenMinutes
    case never

    static let standard = LockAfter.oneMinute

    var id: String { rawValue }

    var title: String {
        switch self {
        case .immediately: "Immediately"
        case .oneMinute: "1 minute"
        case .fiveMinutes: "5 minutes"
        case .fifteenMinutes: "15 minutes"
        case .never: "Never"
        }
    }

    /// The longest time away that keeps the app unlocked; nil when the setting has no time (`never`, `immediately`).
    var grace: TimeInterval? {
        switch self {
        case .oneMinute: 60
        case .fiveMinutes: 300
        case .fifteenMinutes: 900
        case .immediately, .never: nil
        }
    }
}

/// When the app locks. Pure, so the timing is tested without a clock or a scene.
enum LockPolicy {
    /// Whether the app must be unlocked again. `backgroundedAt` is nil on a cold launch, which always locks: `never` only keeps
    /// an app that is still in memory unlocked. A clock that moved back locks too, since the time away is unknown.
    static func shouldLock(after setting: LockAfter, backgroundedAt: Date?, now: Date) -> Bool {
        guard let backgroundedAt else { return true }
        switch setting {
        case .never: return false
        case .immediately: return true
        case .oneMinute, .fiveMinutes, .fifteenMinutes:
            let away = now.timeIntervalSince(backgroundedAt)
            return away < 0 || away > (setting.grace ?? 0)
        }
    }
}
