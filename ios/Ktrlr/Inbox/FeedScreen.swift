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
                if let feed { FeedMenu(feed: feed) }
            }
            FeedCards(machine: id.machinePart, feed: feed, model: model, isWatched: isWatched)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) { UndoBar().padding(.bottom, ConnectionStrip.height + 8) }
        .overlay(alignment: .bottom) { ConnectionStrip() }
        .navigationTitle(feed?.name ?? "Feed")
        .noNavigationBar()
        .task { await model.open(id, hub: store) }
        .onChange(of: feed, initial: true) { _, feed in known = feed }
    }
}

/// How the feed shows its cards, and which of them notify. A choice shows once the hub has it.
private struct FeedMenu: View {
    @Environment(HubStore.self) private var store
    @Environment(FeedActions.self) private var actions
    let feed: Feed

    private var spoken: String {
        let cards = cardOptions().first { $0.word == feed.cards }?.label
        return [notifyOptions().first { $0.word == feed.notify }?.label, cards].compactMap { $0 }.joined(separator: ", ")
    }

    var body: some View {
        Menu {
            Section("Cards in the list") {
                choices(cardOptions(), chosen: feed.cards, identifier: "cards") { actions.setCards($0, of: feed, hub: store) }
            }
            Section("Notify me about") {
                choices(notifyOptions(), chosen: feed.notify, identifier: "notify") { actions.setNotify($0, of: feed, hub: store) }
            }
        } label: {
            HeaderIcon(symbol: "gearshape")
        }
        .accessibilityLabel("Feed settings")
        .accessibilityValue(spoken)
        .accessibilityIdentifier("feed-settings")
    }

    private func choices(_ options: [FeedOption], chosen: String, identifier: String, choose: @escaping (String) -> Void) -> some View {
        ForEach(options, id: \.word) { option in
            Toggle(isOn: Binding(get: { chosen == option.word }, set: { _ in choose(option.word) })) {
                Text(option.label)
                Text(option.about)
            }
            .accessibilityIdentifier("\(identifier)-\(option.word)")
        }
    }
}

struct FeedCards: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(FeedActions.self) private var actions
    @Environment(\.theme) private var theme
    let machine: String
    let feed: Feed?
    let model: FeedModel
    let isWatched: Bool
    @State private var showsArchived = false
    /// The very long notes that show all of their text.
    @State private var whole: Set<String> = []
    @State private var reading = ReadingPlace()
    /// Where the cards start on the screen, under the day that is held there.
    @State private var top: CGFloat = 0
    @State private var hold = ListHold()

    private var view: FeedView { model.view }
    private var isShort: Bool { feed?.cards == "short" }

    /// The rows that come and go, in the order of the list.
    private var rows: [String] {
        (view.open.cards.isEmpty ? ["empty"] : []) + view.open.cards.map(\.row) + (view.open.hasMore ? ["more"] : []) + (showsArchived ? view.archived.cards.map(\.row) : [])
    }

    private func readMore(_ archived: Bool) async { await model.readMore(archived: archived) }

    private func reload() async {
        if store.isLive { await model.reload() } else { store.wake() }
    }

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
                Section {
                    ForEach(day.cards, id: \.id) { card in
                        row(card)
                    }
                } header: {
                    DayBand(label: day.label, markRead: day.cards.contains(where: \.unread) ? { mark(day.cards) } : nil)
                }
                .listSectionSeparator(.hidden)
            }
            Section {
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
            .listSectionSeparator(.hidden)
        }
        .treeList()
        .held(by: hold)
        .onChange(of: rows) { old, new in hold.rowsChange(from: old, to: new, under: top + DayBand.height) }
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { top = $0 }
        .onChange(of: reading) {
            guard isWatched else { return }
            let passed = reading.takePassed(in: view.open.cards)
            if !passed.isEmpty { Task { await model.markRead(passed) } }
        }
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

    private func mark(_ cards: [Card]) {
        actions.mark(cards, read: true, in: model)
    }

    private func row(_ card: Card) -> some View {
        CardRow(card: card, isShort: isShort, isWhole: whole.contains(card.id)) {
            if whole.remove(card.id) == nil { whole.insert(card.id) }
        }
        // Before the row's own modifiers: around them it makes the list forget its insets, separator and background.
        // With the card's change in the value, a card that changes is placed again.
        .onGeometryChange(for: ReadingPlace.Sight.self) { [top, changed = card.atMs] row in
            .init(spot: row.frame(in: .global).maxY <= top + DayBand.height ? .above : .onScreen, change: changed)
        } action: { sight in
            if card.archived == nil { reading.place(card.id, at: sight) }
        }
        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { hold.place(card.row, at: $0) }
        .onAppear {
            reading.comeBack(card.id)
            hold.comeBack(card.row)
        }
        .onDisappear {
            reading.leave(card.id)
            hold.leave(card.row)
        }
        .treeRow()
        .swipeActions(edge: .trailing, allowsFullSwipe: true) {
            Button(card.archived == nil ? "Archive" : "Bring back", systemImage: card.archived == nil ? "archivebox" : "tray.and.arrow.up") {
                actions.archive(card, hub: store)
            }
            .tint(theme.color("accent"))
        }
        .swipeActions(edge: .leading, allowsFullSwipe: true) {
            if card.archived == nil {
                Button(card.unread ? "Read" : "Unread", systemImage: card.unread ? "envelope.open" : "envelope.badge") {
                    actions.mark([card], read: card.unread, in: model)
                }
                .tint(theme.color("accent"))
            }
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

private extension Card {
    /// Names its row in the list, which is another one in the archive.
    var row: String { (archived == nil ? "open " : "archived ") + id }
}

/// Which cards are on the screen, to tell which went off its top. A card is read once the person scrolled past it: one that was never on the
/// screen, such as one that came in above, is not, and neither is a change that came after they saw it.
struct ReadingPlace: Equatable {
    enum Spot { case above, onScreen }

    /// Where a card is, and which of its changes shows.
    struct Sight: Equatable {
        let spot: Spot
        let change: Int64
    }

    private var onScreen: Set<String> = []
    private var last: [String: Sight] = [:]
    private var shown: [String: Int64] = [:]

    mutating func place(_ card: String, at sight: Sight) {
        last[card] = sight
        switch sight.spot {
        case .onScreen:
            onScreen.insert(card)
            shown[card] = sight.change
        case .above: onScreen.remove(card)
        }
    }

    mutating func leave(_ card: String) { onScreen.remove(card) }

    /// A row that leaves under an opened card and comes back in the same place reports no new one.
    mutating func comeBack(_ card: String) {
        guard let sight = last[card], sight.spot == .onScreen else { return }
        onScreen.insert(card)
        shown[card] = sight.change
    }

    /// The cards that were on the screen as they are now, and are above everything on it. Each pass counts once, so a card that someone
    /// marks unread later stays unread until it was on the screen again.
    mutating func takePassed(in cards: [Card]) -> [String] {
        guard let first = cards.firstIndex(where: { onScreen.contains($0.id) }) else { return [] }
        let passed = cards[..<first].filter { shown[$0.id] == $0.atMs }.map(\.id)
        for id in passed { shown[id] = nil }
        return passed
    }
}

/// A day's heading, which stays at the top while its cards scroll, with Mark as read while one of them is unread.
struct DayBand: View {
    static let height: CGFloat = 48

    @Environment(\.theme) private var theme
    let label: String
    let markRead: (() -> Void)?

    var body: some View {
        HStack(spacing: 10) {
            Text(label)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            if let markRead {
                Button("Mark as read", action: markRead)
                    .buttonStyle(QuietButtonStyle())
                    .accessibilityLabel("Mark \(label) as read")
                    .accessibilityIdentifier("day-read-\(label)")
            }
        }
        .lineLimit(1)
        .textCase(nil)
        .padding(.horizontal, TreeInset.edge)
        .frame(maxWidth: .infinity, minHeight: Self.height)
        .background(theme.color("raised"))
        .overlay(alignment: .top) { Hairline().offset(y: -0.5) }
        .overlay(alignment: .bottom) { Hairline() }
        .listRowInsets(EdgeInsets())
    }
}

/// Brings back the card that was archived last, for a few seconds after it went.
struct UndoBar: View {
    @Environment(HubStore.self) private var store
    @Environment(FeedActions.self) private var actions
    @Environment(\.theme) private var theme

    var body: some View {
        Group {
            if let card = actions.archivedLast {
                HStack(spacing: 12) {
                    Text("Archived \"\(card.title)\"")
                        .font(.subheadline)
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Undo") { actions.undoArchive(hub: store) }
                        .buttonStyle(QuietButtonStyle())
                        .accessibilityIdentifier("archive-undo")
                }
                .padding(.leading, 16)
                .padding(.trailing, 10)
                .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay { RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.color("border")) }
                .shadow(color: .black.opacity(0.25), radius: 12, y: 4)
                .padding(.horizontal, 12)
                .transition(.opacity)
            }
        }
        .animation(.default, value: actions.archivedLast?.id)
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
