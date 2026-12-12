#if DEBUG
import KtrlrCore
import SwiftUI

/// The poke build's picker: the sessions and loose terminals of a hub reached through the localhost bridge
/// (scripts/ios-poke). Debug builds only; the ssh hub replaces it.
struct PokeEndpoints {
    let daemon: String
    let core: String

    static var fromEnvironment: PokeEndpoints? {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"] else { return nil }
        return PokeEndpoints(daemon: daemon, core: core)
    }
}

struct PokeTarget: Hashable {
    let address: String
    let name: String
}

@MainActor @Observable
final class PokeStore {
    enum State {
        case connecting
        case failed(String)
        case ready(sessions: [PokeSession], loose: [PokeTerminal])
    }

    private(set) var state = State.connecting
    private(set) var hub: PokeHub?
    private let endpoints: PokeEndpoints

    init(endpoints: PokeEndpoints) {
        self.endpoints = endpoints
    }

    func load() async {
        do {
            let hub: PokeHub
            if let connected = self.hub {
                hub = connected
            } else {
                hub = try await PokeHub.connect(daemonAddr: endpoints.daemon, coreAddr: endpoints.core)
                self.hub = hub
            }
            state = .ready(sessions: try await hub.sessions(), loose: try await hub.terminals())
        } catch {
            hub = nil
            state = .failed(error.localizedDescription)
        }
    }
}

struct PokeSessionsScreen: View {
    @State private var store: PokeStore

    init(endpoints: PokeEndpoints) {
        _store = State(initialValue: PokeStore(endpoints: endpoints))
    }

    var body: some View {
        NavigationStack {
            content
                .navigationTitle("Sessions")
                .navigationBarTitleDisplayMode(.large)
                .navigationDestination(for: PokeTarget.self) { target in
                    if let hub = store.hub {
                        TerminalPage(title: target.name) { cols, rows, listener in
                            try await hub.openTerminal(address: target.address, cols: cols, rows: rows, listener: listener)
                        }
                    }
                }
                .toolbar {
                    Button("Reload", systemImage: "arrow.clockwise") { Task { await store.load() } }
                }
        }
        .task { await store.load() }
    }

    @ViewBuilder
    private var content: some View {
        switch store.state {
        case .connecting:
            ProgressView("Connecting...")
        case .failed(let message):
            ContentUnavailableView("Cannot reach the hub", systemImage: "wifi.exclamationmark", description: Text(message))
        case .ready(let sessions, let loose):
            List {
                ForEach(groups(sessions), id: \.label) { group in
                    Section(group.label) {
                        ForEach(group.sessions, id: \.name) { session in
                            sessionRows(session)
                        }
                    }
                }
                if !loose.isEmpty {
                    Section("Terminals") {
                        ForEach(loose, id: \.address) { terminal in
                            row(terminal)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func sessionRows(_ session: PokeSession) -> some View {
        Text(session.name).font(.headline)
        ForEach(session.terminals, id: \.address) { terminal in
            row(terminal)
        }
    }

    private func row(_ terminal: PokeTerminal) -> some View {
        NavigationLink(value: PokeTarget(address: terminal.address, name: terminal.name)) {
            LabeledContent(terminal.name, value: terminal.status)
        }
        .accessibilityIdentifier("terminal-\(terminal.name)")
    }

    private func groups(_ sessions: [PokeSession]) -> [(label: String, sessions: [PokeSession])] {
        var order: [String] = []
        var bySection: [String: [PokeSession]] = [:]
        for session in sessions {
            let label = session.group.isEmpty ? "Other" : session.group
            if bySection[label] == nil { order.append(label) }
            bySection[label, default: []].append(session)
        }
        return order.map { ($0, bySection[$0] ?? []) }
    }
}
#endif
