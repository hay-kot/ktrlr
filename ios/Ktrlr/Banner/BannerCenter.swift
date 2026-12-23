import SwiftUI

/// Holds the banner queue the policy decides. The root view feeds it what the hub and the navigation show; the banner view reads
/// the banner on screen.
@MainActor @Observable
final class BannerCenter {
    private(set) var policy = BannerPolicy()

    func update(_ input: BannerInput) {
        var next = policy
        next.update(input)
        if next != policy { policy = next }
    }

    /// Forgets what it has seen, for a hub that is another one.
    func reset() {
        policy = BannerPolicy()
    }

    func dismiss(_ id: String) {
        policy.dismiss(id)
    }

    func dismissAll() {
        policy.dismissAll()
    }
}

extension HubStore {
    /// What the banner policy needs from the hub.
    var bannerItems: [BannerItem] {
        needsYou.map { BannerItem(id: $0.id, session: $0.session, terminal: $0.terminal) }
    }

    var bannerSessions: [BannerSession] {
        snapshot.sessions.map { BannerSession(id: $0.id, status: $0.status, stale: $0.stale) }
    }
}
