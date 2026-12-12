import KtrlrCore
import SwiftUI

struct SessionRef: Hashable {
    let id: String
}

struct LooseTerminalRef: Hashable {
    let address: String
    let name: String
}

struct SessionsTab: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @State private var chip = SessionChip.all

    var body: some View {
        @Bindable var nav = nav
        NavigationStack(path: $nav.sessionsPath) {
            content
                .navigationTitle("Sessions")
                .navigationBarTitleDisplayMode(.inline)
                .linkCapsule()
                .navigationDestination(for: SessionRef.self) { SessionScreen(id: $0.id).id($0.id) }
                .navigationDestination(for: LooseTerminalRef.self) { terminal in
                    TerminalPage(title: terminal.name, address: terminal.address) { cols, rows, listener in
                        try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, listener: listener)
                    }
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

    /// A chip whose sessions are gone falls back to All, so the list never sits empty behind a chip nobody can see.
    private var shown: SessionChip {
        let chips = chips
        switch chip {
        case .all: return .all
        case .needsYou: return chips.needsYou > 0 ? chip : .all
        case .lane(let name): return chips.lanes.contains { $0.name == name } ? chip : .all
        case .machine(let name): return chips.machines.contains { $0.name == name } ? chip : .all
        }
    }

    private var loose: [LooseTerminal] {
        switch shown {
        case .all: store.snapshot.looseTerminals
        case .machine(let name): store.snapshot.looseTerminals.filter { $0.machine == name }
        default: []
        }
    }

    private var list: some View {
        let bands = groupSessions(sessions: shown == .needsYou ? waiting : store.snapshot.sessions, filter: shown.filter)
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
                    }
                } header: {
                    BandHeader(band: band, machines: store.snapshot.machines)
                }
                .opacity(band.kind == .offlineMachine || !store.isLive ? 0.55 : 1)
            }
            if !loose.isEmpty {
                Section("Terminals") {
                    ForEach(loose, id: \.address) { terminal in
                        if store.terminalsSupported {
                            NavigationLink(value: LooseTerminalRef(address: terminal.address, name: terminal.name)) {
                                LooseTerminalRow(terminal: terminal)
                            }
                            .accessibilityIdentifier("terminal-\(terminal.name)")
                            .disabled(!store.canWrite)
                        } else {
                            LooseTerminalRow(terminal: terminal, note: "Terminals over ssh come next")
                                .opacity(0.55)
                                .accessibilityIdentifier("terminal-\(terminal.name)")
                        }
                    }
                }
                .opacity(store.isLive ? 1 : 0.55)
            }
            if bands.isEmpty && loose.isEmpty {
                emptyRow
            }
        }
        .listStyle(.insetGrouped)
        .safeAreaBar(edge: .top, spacing: 0) {
            FilterChips(chips: chips, selection: $chip)
        }
        .refreshable { await store.refresh() }
    }

    @ViewBuilder
    private var emptyRow: some View {
        if shown == .all {
            ContentUnavailableView("No sessions", systemImage: "terminal", description: Text("Start one on your desktop."))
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
