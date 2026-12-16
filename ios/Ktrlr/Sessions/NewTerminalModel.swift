import KtrlrCore
import SwiftUI

/// The New terminal form's state. The rules live in the core (`new_terminal.rs`): the folders, what counts as a typed one and the
/// call itself. This holds what the person picked and where the start is.
@MainActor @Observable
final class NewTerminalModel {
    enum Phase: Equatable {
        case editing
        case starting
        case failed(String)
        case started(StartedTerminal)
    }

    private let store: HubStore
    private(set) var machine: String
    var folder = terminalHomeFolder() { didSet { if case .failed = phase { phase = .editing } } }
    private(set) var folders: NewTerminalFolders?
    private(set) var loadError: String?
    private(set) var phase = Phase.editing
    private var loads = 0

    init(store: HubStore, lastMachine: String?) {
        self.store = store
        machine = newSessionDefaultMachine(choices: newSessionMachines(machines: store.snapshot.machines), lastUsed: lastMachine)
    }

    var machines: [MachineChoice] { newSessionMachines(machines: store.snapshot.machines) }

    var isStarting: Bool { phase == .starting }

    /// Home needs no list, so a terminal can start while the folders are still read or could not be.
    var canStart: Bool { !isStarting && store.canWrite }

    /// A folder of one machine means nothing on another, so a new machine starts at Home.
    func pick(machine: String) async {
        guard machine != self.machine else { return }
        self.machine = machine
        folder = terminalHomeFolder()
        await load()
    }

    func load() async {
        loads += 1
        let mine = loads
        folders = nil
        loadError = nil
        do {
            let read = try await store.newTerminalFolders(machine: machine)
            guard mine == loads else { return }
            folders = read
            loadError = read.reposError
        } catch {
            guard mine == loads else { return }
            loadError = error.plainText
        }
    }

    func start() async {
        guard canStart else { return }
        phase = .starting
        do {
            phase = .started(try await store.startTerminal(machine: machine, path: folder.path))
        } catch {
            phase = .failed(error.plainText)
        }
    }
}
