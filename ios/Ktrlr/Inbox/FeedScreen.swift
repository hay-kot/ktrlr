import KtrlrCore
import SwiftUI

/// The cards of one feed in one column, newest first, with the archived ones under them.
struct FeedScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppLock.self) private var lock: AppLock?
    @Environment(AppNavigation.self) private var nav
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.theme) private var theme
    let id: String
    @State private var model = FeedModel()
    /// The feed as it was listed last, for one that was deleted while it is open.
    @State private var known: Feed?

    private var feed: Feed? { store.snapshot.feeds.first { $0.id == id } ?? known }

    /// The person looks at what the hub has now, with no card over it.
    private var isWatched: Bool {
        scenePhase == .active && lock?.isCovered != true && nav.path.count == 2 && store.isLive && model.view.isCurrent
    }

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: feed?.name ?? "Feed") {
                PageMark()
                if let feed { NotifyMenu(feed: feed) }
            }
            FeedCards(machine: id.machinePart, view: model.view) { await model.readMore(archived: $0) } reload: {
                if store.isLive { await model.reload() } else { store.wake() }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) { ConnectionStrip() }
        .navigationTitle(feed?.name ?? "Feed")
        .noNavigationBar()
        .task { await model.open(id, hub: store) }
        .onChange(of: feed, initial: true) { _, feed in known = feed }
        .onChange(of: isWatched, initial: true) { _, isWatched in model.watch(isWatched) }
        .onDisappear { model.watch(false) }
    }
}

/// Which cards of the feed notify. The choice shows once the hub has it.
private struct NotifyMenu: View {
    @Environment(HubStore.self) private var store
    @Environment(FeedActions.self) private var actions
    let feed: Feed

    var body: some View {
        Menu {
            Section("Notify me about") {
                ForEach(notifyOptions(), id: \.word) { option in
                    Toggle(isOn: Binding(get: { feed.notify == option.word }, set: { _ in actions.setNotify(option.word, of: feed, hub: store) })) {
                        Text(option.label)
                        Text(option.about)
                    }
                    .accessibilityIdentifier("notify-\(option.word)")
                }
            }
        } label: {
            HeaderIcon(symbol: feed.notify == "muted" ? "bell.slash" : "bell")
        }
        .accessibilityLabel("Notifications")
        .accessibilityValue(notifyOptions().first { $0.word == feed.notify }?.label ?? "")
        .accessibilityIdentifier("feed-notify")
    }
}

struct FeedCards: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(FeedActions.self) private var actions
    @Environment(\.theme) private var theme
    let machine: String
    let view: FeedView
    let readMore: (Bool) async -> Void
    let reload: () async -> Void
    @State private var showsArchived = false

    var body: some View {
        if view.open.isLoaded {
            cards
        } else if store.isLive, view.problem == nil {
            ProgressView("Reading cards...")
        } else {
            ContentUnavailableView {
                Label("No cards from \(devices.label(of: machine)) yet", systemImage: "wifi.slash")
            } description: {
                Text(view.problem ?? "They show here when it can be reached.")
            } actions: {
                Button("Try again") { Task { await reload() } }
                    .accessibilityIdentifier("feed-retry")
            }
        }
    }

    private var cards: some View {
        List {
            if view.open.cards.isEmpty {
                VStack(spacing: 6) {
                    Text("Nothing in this feed yet")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(theme.color("foreground"))
                    Text("Cards show here when an agent or a script posts one.")
                        .font(.subheadline)
                        .foregroundStyle(theme.color("muted"))
                }
                .multilineTextAlignment(.center)
                .padding(.horizontal, 32)
                .padding(.vertical, 72)
                .frame(maxWidth: .infinity)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("feed-empty")
                .treeRow()
            }
            ForEach(CardDayGroup.of(view.open.cards, now: Date())) { day in
                Text(day.label).groupHeading(theme)
                    .accessibilityAddTraits(.isHeader)
                    .treeRow()
                ForEach(day.cards, id: \.id, content: row)
            }
            if view.open.hasMore { more(archived: false) }
            archive
            if let problem = view.problem {
                Text("Couldn't read the cards. \(problem)")
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
                    .padding(TreeInset.edge)
                    .accessibilityIdentifier("feed-problem")
                    .treeRow()
            }
        }
        .treeList()
        .refreshable { await reload() }
        .accessibilityIdentifier("feed-cards")
    }

    @ViewBuilder
    private var archive: some View {
        Button {
            showsArchived.toggle()
        } label: {
            HStack(spacing: 10) {
                Text("Archived").font(.footnote.weight(.semibold))
                FoldArrow(isOpen: showsArchived)
                Spacer(minLength: 0)
            }
            .foregroundStyle(theme.color("muted"))
            .padding(.horizontal, TreeInset.edge)
            .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .accessibilityValue(showsArchived ? "Open" : "Folded")
        .accessibilityIdentifier("feed-archived")
        .treeRow()
        if showsArchived {
            if view.archived.isLoaded {
                if view.archived.cards.isEmpty { note("Nothing is archived") }
                ForEach(view.archived.cards, id: \.id, content: row)
                if view.archived.hasMore { more(archived: true) }
            } else if store.isLive, view.problem == nil {
                note("Reading cards...").task { await readMore(true) }
            } else {
                note("Archived cards show here when \(devices.label(of: machine)) can be reached.")
                if store.isLive { retry(archived: true) }
            }
        }
    }

    private func note(_ words: String) -> some View {
        Text(words)
            .font(.subheadline)
            .foregroundStyle(theme.color("muted"))
            .padding(.horizontal, TreeInset.edge)
            .padding(.bottom, 16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .treeRow()
    }

    private func row(_ card: Card) -> some View {
        CardRow(card: card)
            .treeRow()
            .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                Button(card.archived == nil ? "Archive" : "Bring back", systemImage: card.archived == nil ? "archivebox" : "tray.and.arrow.up") {
                    actions.archive(card, hub: store)
                }
                .tint(theme.color("accent"))
            }
    }

    /// Asks for the older cards when it scrolls in, and again after a link came back. After a read that failed the person asks.
    @ViewBuilder
    private func more(archived: Bool) -> some View {
        if store.isLive, view.problem != nil {
            retry(archived: archived)
        } else {
            ProgressView()
                .opacity(store.isLive ? 1 : 0)
                .frame(maxWidth: .infinity, minHeight: 60)
                .task(id: Reached(count: archived ? view.archived.cards.count : view.open.cards.count, isLive: store.isLive)) {
                    if store.isLive { await readMore(archived) }
                }
                .treeRow()
        }
    }

    private func retry(archived: Bool) -> some View {
        Button("Try again") { Task { await readMore(archived) } }
            .frame(maxWidth: .infinity, minHeight: 60)
            .accessibilityIdentifier("cards-retry")
            .treeRow()
    }

    private struct Reached: Equatable {
        let count: Int
        let isLive: Bool
    }
}

/// The cards of one day, as the core splits them.
struct CardDayGroup: Identifiable, Equatable {
    let label: String
    let cards: [Card]

    var id: String { label }

    static func of(_ cards: [Card], now: Date, zone: TimeZone = .current) -> [CardDayGroup] {
        let days = cardDays(timesMs: cards.map(\.atMs), nowMs: Int64(now.timeIntervalSince1970 * 1000), offsetSecs: Int64(zone.secondsFromGMT(for: now)))
        var rest = cards[...]
        return days.map { day in
            defer { rest = rest.dropFirst(Int(day.count)) }
            return CardDayGroup(label: day.label, cards: Array(rest.prefix(Int(day.count))))
        }
    }
}
