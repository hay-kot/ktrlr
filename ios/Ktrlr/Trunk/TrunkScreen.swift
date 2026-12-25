import KtrlrCore
import SwiftUI

/// The app's home: every chat, session, agent and terminal as one tree in the desktop sidebar's sections, under a one-row header with the
/// sidebar button, the mark for what waits on the person, and the plus. The filter shows after a pull.
struct TrunkScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @State private var filter = ""
    @State private var showsFilter = false
    @State private var creating = false
    @State private var startingTerminal = false
    @State private var lifecycle = SessionLifecycle()
    @FocusState private var isTyping: Bool

    var body: some View {
        VStack(spacing: 0) {
            header
            if showsFilter, store.hasHub {
                FilterRow(filter: $filter, isTyping: $isTyping, cancel: hideFilter)
                    .transition(.opacity)
            }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) {
            if store.hasHub { ConnectionStrip() }
        }
        .navigationTitle("ktrlr")
        .noNavigationBar()
        .sheet(isPresented: $creating) {
            NewSessionSheet { nav.open(session: $0) }
        }
        .sheet(isPresented: $startingTerminal) {
            NewTerminalSheet { nav.open(terminal: LooseTerminalRef(address: $0.address, name: $0.name, machine: $0.address.machinePart)) }
        }
        .sessionLifecycle(lifecycle)
        .onAppear {
            lifecycle.onAdded = { session, part in nav.open(SessionRef(id: session, part: part)) }
        }
    }

    private var header: some View {
        PageHeader(title: "Sessions", titleAction: store.hasHub ? (name: "Filter", run: { showFilter(focus: true) }) : nil) {
            Button { nav.openSidebar() } label: { HeaderIcon(symbol: "sidebar.left") }
                .buttonStyle(.plain)
                .accessibilityLabel("Sidebar")
                .accessibilityIdentifier("sidebar")
        } trailing: {
            PageMark()
            newMenu
        }
        .allowsHitTesting(lifecycle.renaming == nil)
    }

    private var newMenu: some View {
        Menu {
            Button("New session", systemImage: "square.stack") { creating = true }
                .accessibilityIdentifier("new-session")
            Button("New terminal", systemImage: "terminal") { startingTerminal = true }
                .accessibilityIdentifier("new-terminal")
        } label: {
            HeaderIcon(symbol: "plus")
        }
        .disabled(!store.canWrite)
        .opacity(store.canWrite ? 1 : 0.4)
        .accessibilityLabel("New")
        .accessibilityIdentifier("new")
    }

    private func showFilter(focus: Bool) {
        guard store.hasHub else { return }
        withFold { showsFilter = true }
        if focus { Task { isTyping = true } }
    }

    private func hideFilter() {
        filter = ""
        isTyping = false
        withFold { showsFilter = false }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice()
        } else if !store.hasData {
            HubNoData()
        } else {
            tree
        }
    }

    @ViewBuilder
    private var tree: some View {
        let sections = trunk(snapshot: store.shownSnapshot, query: filter)
        if !sections.isEmpty {
            TreeList(sections: sections, filter: filter, lifecycle: lifecycle) {
                showFilter(focus: false)
            } onScrollAway: {
                // An empty row that nobody types in has no Cancel, so this is its way out.
                if filter.isEmpty, !isTyping { withFold { showsFilter = false } }
            }
        } else if filter.isEmpty {
            ContentUnavailableView {
                Label("No sessions yet", systemImage: "terminal")
            } description: {
                Text("Start one here or on the computer.")
            } actions: {
                Button("New session") { creating = true }
                    .disabled(!store.canWrite)
            }
        } else {
            ContentUnavailableView {
                Label("Nothing matches", systemImage: "line.3.horizontal.decrease")
            } description: {
                Text("No session, agent or terminal matches \u{201c}\(filter)\u{201d}.")
            } actions: {
                Button("Clear the filter") { filter = "" }
                    .accessibilityIdentifier("filter-clear-all")
            }
        }
    }
}

extension String {
    /// The machine of an address or id: `box` of `box/t7`.
    var machinePart: String { split(separator: "/").first.map(String.init) ?? self }
}

struct TreeList: View {
    @Environment(HubStore.self) private var store
    @Environment(TrunkMemory.self) private var memory
    let sections: [TreeSection]
    var filter = ""
    let lifecycle: SessionLifecycle
    /// The tree was pulled down past a short distance: the filter shows, whatever the refresh does after a longer pull.
    var onPull: () -> Void = {}
    /// The tree was scrolled up by the same distance, as when Mail's search field scrolls out of sight.
    var onScrollAway: () -> Void = {}

    private static let pullDistance: CGFloat = 36

    var body: some View {
        let look = TreeLook(words: filterWords(query: filter), isFiltered: !filter.isEmpty, seeks: filterSeeks(query: filter), lifecycle: lifecycle)
        List {
            ForEach(sections, id: \.kind) { section in
                let key = "section:\(section.kind.title)"
                // A filter shows what it leaves, whatever was folded before.
                let isOpen = look.isFiltered || !memory.isFolded(key)
                Section {
                    if isOpen {
                        ForEach(section.machines, id: \.name) { machine in
                            MachineBranch(section: section, machine: machine, look: look)
                        }
                    }
                } header: {
                    SectionBand(title: section.kind.title, count: Int(section.count), isOpen: isOpen, toggle: look.isFiltered ? nil : { memory.setFolded(isOpen, key) })
                        // A tap here while a name is edited only saves it.
                        .allowsHitTesting(lifecycle.renaming == nil)
                }
                .listSectionSeparator(.hidden)
            }
        }
        .treeList()
        // The way out of a rename that keeps the old name.
        .scrollDismissesKeyboard(.immediately)
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .onScrollGeometryChange(for: CGFloat.self) { geometry in
            -(geometry.contentOffset.y + geometry.contentInsets.top)
        } action: { old, new in
            if old <= Self.pullDistance, new > Self.pullDistance { onPull() }
            if old >= -Self.pullDistance, new < -Self.pullDistance { onScrollAway() }
        }
        .accessibilityIdentifier("tree")
    }
}

/// What the filter and the screen mean for every row of the tree.
private struct TreeLook {
    let words: [String]
    let isFiltered: Bool
    /// The filter looks for particular rows, so those in a fold show too.
    let seeks: Bool
    let lifecycle: SessionLifecycle
}

extension SectionKind {
    /// The desktop sidebar's words.
    var title: String {
        switch self {
        case .chats: "Chats"
        case .sessions: "Sessions"
        case .terminals: "Terminals"
        }
    }

    /// What the desktop calls a chat or session that does not run.
    var stoppedWord: String { self == .chats ? "ended" : "stopped" }
}

/// What one machine has in a section.
private struct MachineBranch: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(TrunkMemory.self) private var memory
    @Environment(\.theme) private var theme
    let section: TreeSection
    let machine: TreeMachine
    let look: TreeLook

    var body: some View {
        if section.namesMachines {
            MachineHeading(name: devices.label(of: machine.name), isOffline: machine.offline).treeRow()
        }
        Group {
            ForEach(machine.groups, id: \.id) { group in
                let key = "stopped:\(group.id)"
                let isOpen = look.seeks || !memory.isFolded(key, byDefault: true)
                let toggle = look.seeks ? nil : { memory.setFolded(isOpen, key) }
                let stopped = "\(group.stopped.count) \(section.kind.stoppedWord)"
                if group.running.isEmpty {
                    StoppedRow(place: highlighted(group.label, words: look.words, theme: theme), stopped: stopped, isOpen: isOpen, toggle: toggle)
                        .accessibilityIdentifier("stopped-\(group.label)")
                        .allowsHitTesting(look.lifecycle.renaming == nil)
                        .treeRow()
                } else {
                    Text(highlighted(group.label, words: look.words, theme: theme))
                        .groupHeading(theme)
                        .accessibilityAddTraits(.isHeader)
                        .treeRow()
                    ForEach(group.running, id: \.session.id) { SessionBranch(row: $0, look: look) }
                    if !group.stopped.isEmpty {
                        StoppedRow(stopped: stopped, isOpen: isOpen, toggle: toggle)
                            .accessibilityIdentifier("stopped-\(group.label)")
                            .allowsHitTesting(look.lifecycle.renaming == nil)
                            .treeRow()
                    }
                }
                if isOpen {
                    ForEach(group.stopped, id: \.session.id) { SessionBranch(row: $0, look: look) }
                }
            }
            ForEach(machine.loose, id: \.terminal.address) { LooseRow(row: $0, words: look.words, lifecycle: look.lifecycle) }
        }
        .opacity(machine.offline ? 0.55 : 1)
    }
}

/// A session and, while its branch is open, its parts. A session with one part is one row with that part's icon at its end.
private struct SessionBranch: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(TrunkMemory.self) private var memory
    @Environment(\.theme) private var theme
    @Environment(\.dynamicTypeSize) private var typeSize
    let row: TreeSession
    let look: TreeLook

    /// The icons at the end of a folded session stop here, so a long branch leaves room for the name.
    private static let iconLimit = 4

    private var session: Session { row.session }
    /// As the core's tree sorts it: a stopped session with a terminal that still runs draws as a running one, so its parts show.
    private var isStopped: Bool { session.state == "stopped" && session.terminals.isEmpty }
    private var inset: CGFloat { isStopped ? TreeInset.stopped : TreeInset.session }

    /// All parts of the session, also those the filter hides.
    private var parts: [TreePart] { look.isFiltered ? sessionParts(session: session, needsYou: []) : row.parts }

    private var isOpen: Bool {
        guard parts.count > 1 else { return false }
        // The filter matched a part: it shows, whatever the fold says.
        return row.parts.count < parts.count || !memory.isFolded(session.id, byDefault: isStopped)
    }

    private var asks: Bool { row.asks && !(isOpen && row.parts.contains(where: \.asks)) }

    var body: some View {
        let isOpen = isOpen
        let target = ActionRow.session(session.id)
        TreeButton(row: target, lifecycle: look.lifecycle, spoken: spoken, identifier: "session-\(session.name)") {
            nav.push(SessionRef(id: session.id))
        } label: {
            HStack(spacing: 8) {
                let font = Font.body.weight(isStopped ? .regular : .medium)
                if look.lifecycle.renaming == target {
                    RenameField(lifecycle: look.lifecycle, font: font)
                } else {
                    Text(highlighted(look.lifecycle.name(of: target, session.name), words: look.words, theme: theme))
                        .font(font)
                        .foregroundStyle(theme.color(isStopped ? "dim" : "foreground"))
                        .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                        .multilineTextAlignment(.leading)
                }
                Spacer(minLength: 8)
                if asks { AskMark() }
                if !isOpen, !isStopped {
                    ForEach(row.parts.prefix(Self.iconLimit), id: \.id) { PartIcon(program: $0.program) }
                }
            }
            .padding(.leading, inset)
            .padding(.trailing, TreeInset.edge)
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) { SessionSwipeAction(session: session, lifecycle: look.lifecycle) }
        .contextMenu {
            if parts.count > 1 {
                Button(isOpen ? "Fold" : "Unfold", systemImage: isOpen ? "chevron.up" : "chevron.down") {
                    withFold { memory.setFolded(isOpen, session.id) }
                }
                .accessibilityIdentifier("session-fold")
                .plainMenuRows()
            }
            AddPartButton(session: session, lifecycle: look.lifecycle)
            SessionActionButtons(session: session, lifecycle: look.lifecycle)
        }
        .treeRow()
        if isOpen {
            ForEach(Array(row.parts.enumerated()), id: \.element.id) { index, part in
                let target = ActionRow.part(session: session.id, part: part.id)
                TreeButton(row: target, lifecycle: look.lifecycle, spoken: part.spoken(position: index + 1, of: row.parts.count, session: session.name),
                           identifier: "part-\(session.name)-\(part.name)") {
                    nav.push(SessionRef(id: session.id, part: part.id))
                } label: {
                    PartRow(part: part, isLast: index == row.parts.count - 1, inset: inset, ink: isStopped ? "dim" : "muted", words: look.words, row: target, lifecycle: look.lifecycle)
                }
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    if part.canClose(in: session) { CloseSwipeAction { look.lifecycle.askToClose(part, of: session) } }
                }
                .contextMenu { PartActionButtons(session: session, part: part, lifecycle: look.lifecycle) }
                .treeRow()
            }
        }
    }

    private var spoken: String {
        let count = parts.count
        return [session.name, session.state == "stopped" ? "stopped" : nil, count > 1 ? "\(count) parts" : row.parts.first?.name, asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", ")
    }
}

/// A terminal that no session owns.
private struct LooseRow: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let row: TreeLoose
    let words: [String]
    let lifecycle: SessionLifecycle

    var body: some View {
        let target = row.target
        TreeButton(row: target, lifecycle: lifecycle, spoken: [row.name, "terminal", row.asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", "),
                   identifier: "terminal-\(row.name)") {
            nav.push(LooseTerminalRef(address: row.terminal.address, name: row.name, machine: row.terminal.machine))
        } label: {
            HStack(spacing: 8) {
                if lifecycle.renaming == target {
                    RenameField(lifecycle: lifecycle, font: .body)
                } else {
                    Text(highlighted(lifecycle.name(of: target, row.name), words: words, theme: theme))
                        .font(.body)
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                if row.asks { AskMark() }
                PartIcon(program: "terminal")
            }
            .padding(.leading, TreeInset.session)
            .padding(.trailing, TreeInset.edge)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) { CloseSwipeAction { lifecycle.askToClose(row) } }
        .contextMenu { LooseActionButtons(row: row, lifecycle: lifecycle) }
        .treeRow()
    }
}
