import KtrlrCore
import SwiftUI

struct SessionRef: Hashable {
    let id: String
    /// The address of the session's terminal to open on. Nil opens the session's default view.
    var terminal: String?
}

struct LooseTerminalRef: Hashable {
    let address: String
    let name: String
}

struct SessionsTab: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @State private var chip = SessionChip.all
    @State private var creating = false
    @State private var startingTerminal = false
    @State private var lifecycle = SessionLifecycle()

    var body: some View {
        @Bindable var nav = nav
        NavigationStack(path: $nav.sessionsPath) {
            content
                .themedList()
                .navigationTitle("Sessions")
                .navigationBarTitleDisplayMode(.inline)
                .linkCapsule()
                .toolbar {
                    if store.hasHub {
                        ToolbarItem(placement: .topBarLeading) {
                            Menu("New", systemImage: "plus") {
                                Button("New session", systemImage: "square.stack") { creating = true }
                                    .accessibilityIdentifier("new-session")
                                Button("New terminal", systemImage: "terminal") { startingTerminal = true }
                                    .accessibilityIdentifier("new-terminal")
                            }
                            .disabled(!store.canWrite)
                            .accessibilityIdentifier("new")
                        }
                    }
                }
                .sheet(isPresented: $creating) {
                    NewSessionSheet { nav.open(session: $0) }
                }
                .sheet(isPresented: $startingTerminal) {
                    NewTerminalSheet { nav.open(terminal: LooseTerminalRef(address: $0.address, name: $0.name)) }
                }
                .sessionLifecycle(lifecycle)
                .navigationDestination(for: SessionRef.self) { SessionScreen(ref: $0).id($0.id) }
                .navigationDestination(for: LooseTerminalRef.self) { terminal in
                    TerminalPage(title: terminal.name, address: terminal.address) { cols, rows, palette, listener in
                        try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, palette: palette, listener: listener)
                    }
                    // The hub sends no event for a plain terminal, so one whose shell ended here would stay in the list.
                    .onDisappear { Task { await store.refresh() } }
                }
        }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice(reason: "Add a device to see its sessions.")
        } else if !store.hasData {
            HubNoData()
        } else {
            list
        }
    }

    /// The Needs you chip counts the sessions that have an item on the Needs you tab, so the chip and the tab share one source.
    private var chips: SessionChips {
        var chips = sessionChips(sessions: store.snapshot.sessions, needsYou: StatusTable.needsYouWords)
        chips.needsYou = UInt32(waiting.count)
        return chips
    }

    private var waiting: [Session] {
        let ids = store.needsYouSessions
        return store.snapshot.sessions.filter { ids.contains($0.id) }
    }

    private var shown: SessionChip {
        chip.available(in: chips, terminals: store.snapshot.looseTerminals.count)
    }

    private var loose: [LooseTerminal] {
        guard shown.showsLooseTerminals else { return [] }
        if case .machine(let name) = shown { return store.snapshot.looseTerminals.filter { $0.machine == name } }
        return store.snapshot.looseTerminals
    }

    private var list: some View {
        let bands = shown.showsSessions ? groupSessions(sessions: shown == .needsYou ? waiting : store.snapshot.sessions, filter: shown.filter) : []
        let loose = loose
        return List {
            ForEach(bands, id: \.id) { band in
                Section {
                    ForEach(band.sessions, id: \.id) { session in
                        NavigationLink(value: SessionRef(id: session.id)) {
                            SessionRow(session: session)
                        }
                        .accessibilityIdentifier("session-\(session.name)")
                        .disabled(!store.canWrite)
                        .swipeActions(edge: .trailing, allowsFullSwipe: false) { SessionSwipeAction(session: session, lifecycle: lifecycle) }
                        .contextMenu { SessionActionButtons(session: session, lifecycle: lifecycle) }
                    }
                } header: {
                    BandHeader(band: band, machines: store.snapshot.machines)
                }
                .themedRows()
                .opacity(band.kind == .offlineMachine || !store.isLive ? 0.55 : 1)
            }
            if !loose.isEmpty {
                Section("Terminals") {
                    ForEach(loose, id: \.address) { terminal in
                        NavigationLink(value: LooseTerminalRef(address: terminal.address, name: terminal.name)) {
                            LooseTerminalRow(terminal: terminal)
                        }
                        .accessibilityIdentifier("terminal-\(terminal.name)")
                        .disabled(!store.canWrite)
                    }
                }
                .themedRows()
                .opacity(store.isLive ? 1 : 0.55)
            }
            if bands.isEmpty && loose.isEmpty {
                emptyRow
            }
        }
        .listStyle(.insetGrouped)
        .safeAreaBar(edge: .top, spacing: 0) {
            FilterChips(chips: chips, terminals: store.snapshot.looseTerminals.count, selection: $chip)
        }
        .refreshable { await store.refresh() }
    }

    @ViewBuilder
    private var emptyRow: some View {
        if shown == .all {
            ContentUnavailableView {
                Label("No sessions", systemImage: "terminal")
            } actions: {
                Button("New session") { creating = true }
                    .disabled(!store.canWrite)
            }
            .listRowBackground(Color.clear)
        } else {
            ContentUnavailableView {
                Label("Nothing matches", systemImage: "line.3.horizontal.decrease")
            } actions: {
                Button("Show all") { chip = .all }
            }
            .listRowBackground(Color.clear)
        }
    }
}

/// A repository, workspace or folder heading with its count; an offline machine's section says so and when its rows are from.
struct BandHeader: View {
    let band: Band
    let machines: [Machine]

    var body: some View {
        HStack {
            Text(title)
            Spacer()
            Text("\(band.sessions.count)")
        }
        .accessibilityElement(children: .combine)
    }

    private var title: String {
        guard band.kind == .offlineMachine, let name = band.machine else { return band.label }
        let asOf = machines.first { $0.name == name }?.asOfMs.map { Date(timeIntervalSince1970: Double($0) / 1000) }
        return ["\(name) \u{00b7} offline", asOf.map { "as of \($0.formatted(date: .omitted, time: .shortened))" }].compactMap { $0 }.joined(separator: " \u{00b7} ")
    }
}
