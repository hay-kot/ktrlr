import KtrlrCore
import SwiftUI

/// One feed on the screen: what the core pushes of it, and the reads the screen asks for. The core keeps the cards, the marks and what was
/// read last; this holds only what goes with the screen.
@MainActor @Observable
final class FeedModel {
    private(set) var view = FeedView(open: .none, archived: .none, problem: nil, isCurrent: false)
    var showsArchived = false
    private var feed: (any OpenFeedProtocol)?
    /// The lists, by whether they are the archived one, whose older cards are being read.
    private var readingMore: Set<Bool> = []

    /// Opens the feed on what the phone read of it last, then reads it. A second call does nothing.
    func open(_ inbox: String, hub: HubStore) async {
        guard feed == nil, let feed = hub.openFeed(inbox, listener: FeedRelay(model: self)) else { return }
        self.feed = feed
        view = feed.view()
        await reload()
    }

    /// A read that fails says so in `view`.
    func reload() async { try? await feed?.reload() }

    /// Reads the next older cards of the feed or of its archive. One at a time: a list asks again for each row that shows.
    func readMore(archived: Bool) async {
        guard let feed, readingMore.insert(archived).inserted else { return }
        defer { readingMore.remove(archived) }
        try? await feed.loadMore(archived: archived)
    }

    /// Marks the cards the person scrolled past. One that does not reach the hub is unread again, and read when it is passed again.
    func markRead(_ cards: [String]) async { try? await feed?.markRead(items: cards) }

    /// Marks cards by hand, where a failure is said.
    func mark(_ cards: [Card], read: Bool) async throws {
        guard let feed else { return }
        if read {
            try await feed.markRead(items: cards.map(\.id))
        } else {
            for card in cards { try await feed.markUnread(item: card.id) }
        }
    }

    fileprivate func apply(_ view: FeedView) { self.view = view }
}

/// One card on the screen, with its updates.
@MainActor @Observable
final class CardModel {
    private(set) var view = CardView(card: nil, updates: [], isLoaded: false, pull: nil, pullProblem: nil, problem: nil)
    private var card: (any OpenCardProtocol)?

    func open(_ id: String, hub: HubStore) async {
        guard card == nil, let card = hub.openCard(id, listener: CardRelay(model: self)) else { return }
        self.card = card
        view = card.view()
        let known = view.card?.atMs
        // Before the read: a pull request's waits for GitHub.
        try? await card.markRead()
        await reload()
        if card.view().card?.atMs != known { try? await card.markRead() }
    }

    func reload() async { try? await card?.reload() }

    fileprivate func apply(_ view: CardView) { self.view = view }
}

private extension CardList {
    static let none = CardList(cards: [], hasMore: false, isLoaded: false)
}

/// Hands the core's pushes to the model on the main queue, in the order they came.
private final class FeedRelay: FeedListener, @unchecked Sendable {
    private weak var model: FeedModel?

    init(model: FeedModel) { self.model = model }

    func onFeed(view: FeedView) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.model?.apply(view) }
        }
    }
}

private final class CardRelay: CardListener, @unchecked Sendable {
    private weak var model: CardModel?

    init(model: CardModel) { self.model = model }

    func onCard(view: CardView) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.model?.apply(view) }
        }
    }
}

/// The pictures of image cards, read once each while the app runs. A picture that could not be read is asked for again by the next card
/// that shows it.
@MainActor @Observable
final class CardPictures {
    enum State {
        case loading
        case ready(UIImage)
        case failed
    }

    private(set) var states: [String: State] = [:]
    /// The oldest first.
    private var order: [String] = []
    private static let capacity = 24

    func state(_ card: Card) -> State { states[Self.key(card)] ?? .loading }

    func load(_ card: Card, hub: HubStore) async {
        let key = Self.key(card)
        switch states[key] {
        case .ready, .loading: return
        case .failed, nil: states[key] = .loading
        }
        let image = try? await UIImage(data: hub.cardImage(card.id))
        guard let image else {
            states[key] = .failed
            return
        }
        states[key] = .ready(image)
        order.append(key)
        if order.count > Self.capacity { states[order.removeFirst()] = nil }
    }

    /// The digest is in it because an agent can replace the picture of a card.
    private static func key(_ card: Card) -> String { "\(card.id) \(card.digest)" }
}

/// An action that did not go through, for the sheet that says so.
struct FeedFailure: Identifiable {
    let id = UUID()
    let title: String
    let name: String
    let message: String
    let retry: () -> Void
}

/// What the person changes in the Inbox, and what went wrong with it. The hub's event moves the card or the setting on the screen. The app
/// has one, so a failure shows also after the person left the screen it began on.
@MainActor @Observable
final class FeedActions {
    var failure: FeedFailure?
    /// The card that was archived in the last seconds, for Undo.
    private(set) var archivedLast: Card?
    private var undoEnds: Task<Void, Never>?

    func archive(_ card: Card, hub: HubStore) {
        let archived = card.archived == nil
        offerUndo(of: nil)
        run(archived ? "Couldn't archive the card" : "Couldn't bring the card back", name: card.title) { [weak self] in
            try await hub.archiveCard(card.id, archived: archived)
            if archived { self?.offerUndo(of: card) }
        }
    }

    func undoArchive(hub: HubStore) {
        guard let card = archivedLast else { return }
        offerUndo(of: nil)
        run("Couldn't bring the card back", name: card.title) { try await hub.archiveCard(card.id, archived: false) }
    }

    private func offerUndo(of card: Card?) {
        undoEnds?.cancel()
        archivedLast = card
        // VoiceOver needs longer to get there than any set time, and the next archive replaces it.
        guard card != nil, !UIAccessibility.isVoiceOverRunning else { return }
        undoEnds = Task { [weak self] in
            try? await Task.sleep(for: .seconds(6))
            if !Task.isCancelled { self?.archivedLast = nil }
        }
    }

    func mark(_ cards: [Card], read: Bool, in model: FeedModel) {
        let title = read ? "Couldn't mark as read" : "Couldn't mark as unread"
        run(title, name: cards.count == 1 ? cards[0].title : "\(cards.count) cards") { try await model.mark(cards, read: read) }
    }

    func setCards(_ word: String, of feed: Feed, hub: HubStore) {
        run("Couldn't change how cards show", name: feed.name) { try await hub.setFeedCards(feed.id, word) }
    }

    func setNotify(_ word: String, of feed: Feed, hub: HubStore) {
        run("Couldn't change what notifies you", name: feed.name) { try await hub.setFeedNotify(feed.id, word) }
    }

    private func run(_ title: String, name: String, _ call: @escaping @MainActor () async throws -> Void) {
        Task { [weak self] in
            do {
                try await call()
            } catch {
                self?.failure = FeedFailure(title: title, name: name, message: error.actionText) { self?.run(title, name: name, call) }
            }
        }
    }
}

extension View {
    func feedFailure(_ actions: FeedActions) -> some View { modifier(FeedFailureSheet(actions: actions)) }
}

private struct FeedFailureSheet: ViewModifier {
    @Environment(\.theme) private var theme
    @Bindable var actions: FeedActions

    func body(content: Content) -> some View {
        content.sheet(item: $actions.failure) { failure in
            ActionSheet(title: failure.title, name: failure.name, cancel: "Close", cancelIdentifier: "failure-close",
                        primary: SheetPrimary(title: "Try again", identifier: "failure-retry") {
                            actions.failure = nil
                            failure.retry()
                        }, dismiss: { actions.failure = nil }) {
                Text(failure.message)
                    .foregroundStyle(theme.color("muted"))
                    .accessibilityIdentifier("failure-message")
            }
        }
    }
}
