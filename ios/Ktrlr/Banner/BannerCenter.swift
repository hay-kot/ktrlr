import SwiftUI

/// Holds the banner queue the policy decides. The root view feeds it what the hub and the navigation show; the banner view reads
/// the banner on screen.
@MainActor @Observable
final class BannerCenter {
    private(set) var policy = BannerPolicy()
    private(set) var edges = BannerEdges()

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

    func headerShown(_ id: UUID, bottom: CGFloat) { edges.shown(id, bottom: bottom) }
    func headerMoved(_ id: UUID, bottom: CGFloat) { edges.moved(id, bottom: bottom) }
    func headerHidden(_ id: UUID) { edges.hidden(id) }
}

/// The bottom edges of the headers on screen, the one that came last at the end. The banner sits under that one, so it never covers
/// a back button, a title or a header's buttons: a pushed page's header comes after the tree's, and the sidebar's after both.
struct BannerEdges: Equatable {
    private var headers: [Header] = []

    private struct Header: Equatable {
        let id: UUID
        var bottom: CGFloat
    }

    /// Where the banner's top goes, on the screen.
    var top: CGFloat { headers.last?.bottom ?? 0 }

    mutating func shown(_ id: UUID, bottom: CGFloat) {
        headers.removeAll { $0.id == id }
        headers.append(Header(id: id, bottom: bottom))
    }

    /// A header that grew or moved keeps its place in the order.
    mutating func moved(_ id: UUID, bottom: CGFloat) {
        guard let index = headers.firstIndex(where: { $0.id == id }) else { return shown(id, bottom: bottom) }
        headers[index].bottom = bottom
    }

    mutating func hidden(_ id: UUID) {
        headers.removeAll { $0.id == id }
    }
}

extension View {
    /// Keeps the banner under this header while it is on screen.
    func keepsBannerBelow() -> some View {
        modifier(BannerFloor())
    }
}

private struct BannerFloor: ViewModifier {
    /// Optional: a header drawn alone, as in a snapshot test, has no banner to keep under it.
    @Environment(BannerCenter.self) private var center: BannerCenter?
    @State private var id = UUID()
    @State private var bottom: CGFloat?
    @State private var isShown = false

    func body(content: Content) -> some View {
        content
            // On the screen: a page's header lies in the navigation stack's own hosting view, which a named space does not reach.
            .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).maxY } action: { bottom in
                self.bottom = bottom
                if isShown { center?.headerMoved(id, bottom: bottom) }
            }
            .onAppear {
                isShown = true
                if let bottom { center?.headerShown(id, bottom: bottom) }
            }
            .onDisappear {
                isShown = false
                center?.headerHidden(id)
            }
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
