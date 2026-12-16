import KtrlrCore
import SwiftUI

/// The New session form's state. The rules live in the core (`new_session.rs`): which machine it opens on, the default name,
/// what blocks sending and the call itself. This holds what the person picked and where the create is.
@MainActor @Observable
final class NewSessionModel {
    enum Phase: Equatable {
        case editing
        /// The create is sent and not answered yet.
        case sending
        /// The daemon made the session and is still checking it out and starting its terminals.
        case creating(CreatedSession)
        case failed(String)
        /// The session runs: its id, to open it.
        case started(String)
    }

    private let store: HubStore
    private(set) var machine: String
    var mode = NewSessionMode.code { didSet { placeEdited(mode != oldValue) } }
    var repo: RepoChoice? {
        didSet {
            placeEdited(repo != oldValue)
            if repo != oldValue { readDefaultAgent() }
        }
    }
    var workspace: WorkspaceChoice? { didSet { placeEdited(workspace != oldValue) } }
    /// An agent command, or nil for the machine's default.
    var agent: String? { didSet { placeEdited(agent != oldValue) } }
    /// The past conversation the session continues, or nil for a new one.
    var resume: PastChoice? { didSet { edited() } }
    var name = "" { didSet { edited() } }
    var prompt = "" { didSet { edited() } }
    private(set) var choices: NewSessionChoices?
    private(set) var loadError: String?
    /// The agent the machine's rules give this repository when none is picked.
    private(set) var defaultAgent: String?
    private(set) var phase = Phase.editing
    private var loads = 0

    init(store: HubStore, lastMachine: String?) {
        self.store = store
        machine = newSessionDefaultMachine(choices: newSessionMachines(machines: store.snapshot.machines), lastUsed: lastMachine)
    }

    var machines: [MachineChoice] { newSessionMachines(machines: store.snapshot.machines) }

    var isLoading: Bool { choices == nil && loadError == nil }

    var form: NewSessionForm {
        NewSessionForm(machine: machine, mode: mode, repo: repo, workspace: workspace, name: name, prompt: prompt, agent: agent, resume: resume)
    }

    /// The name the session gets when the field is left empty, shown as the field's placeholder.
    var defaultName: String {
        var unnamed = form
        unnamed.name = ""
        return newSessionName(form: unnamed)
    }

    /// Off until a repository or workspace is picked: past conversations belong to one.
    var canListPast: Bool { store.canWrite && canListPastConversations(form: form) }

    func pastConversations(query: String) async throws -> PastConversations {
        try await store.pastConversations(form: form, query: query)
    }

    var check: NewSessionCheck { checkNewSession(form: form, sessions: store.snapshot.sessions) }

    var isBusy: Bool {
        switch phase {
        case .sending, .creating: true
        default: false
        }
    }

    var canCreate: Bool {
        guard !isBusy, store.canWrite, case .ready = check else { return false }
        return true
    }

    /// The state of the session being created, as the hub's last snapshot has it. The view waits on it.
    var createdState: String? {
        guard case .creating(let created) = phase else { return nil }
        return store.snapshot.sessions.first { $0.id == created.id }?.state
    }

    func pick(machine: String) async {
        guard machine != self.machine else { return }
        self.machine = machine
        resume = nil
        await load()
    }

    /// Reads the machine's repositories, workspaces and agents. The repository picked before stays when the new machine has it too.
    func load() async {
        loads += 1
        let mine = loads
        let kept = repo
        choices = nil
        loadError = nil
        do {
            let read = try await store.newSessionChoices(machine: machine)
            guard mine == loads else { return }
            choices = read
            repo = read.repos.first { $0.remote == kept?.remote && !$0.remote.isEmpty } ?? read.repos.first
            workspace = newSessionDefaultWorkspace(workspaces: read.workspaces)
            if let agent, !read.agents.contains(where: { $0.command == agent }) { self.agent = nil }
        } catch {
            guard mine == loads else { return }
            repo = nil
            workspace = nil
            loadError = error.plainText
        }
    }

    private func readDefaultAgent() {
        let (machine, repo) = (machine, repo)
        Task {
            let name = await store.newSessionDefaultAgent(machine: machine, repo: repo)
            if machine == self.machine, repo == self.repo { defaultAgent = name }
        }
    }

    func create() async {
        guard canCreate else { return }
        phase = .sending
        do {
            phase = .creating(try await store.createSession(form: form))
            await settle()
        } catch {
            phase = .failed(error.plainText)
        }
    }

    /// Moves on when the hub says the session left `creating`: it runs, or it failed and its run says why.
    func settle() async {
        guard case .creating(let created) = phase, let state = createdState, state != "creating" else { return }
        guard state == "failed" else {
            phase = .started(created.id)
            return
        }
        var reason: String?
        if let run = created.runId { reason = await store.createFailure(runId: run) }
        guard case .creating(created) = phase else { return }
        let why = reason.map { ":\n\($0)\n" } ?? ". "
        phase = .failed("The session did not start\(why)It stays in Sessions as failed and keeps its name, so the next try needs another name.")
    }

    /// A conversation belongs to one agent in one place, so another place or agent drops the pick.
    private func placeEdited(_ changed: Bool) {
        if changed { resume = nil }
        edited()
    }

    /// A change to the form clears the last failure: it was about what was sent.
    private func edited() {
        if case .failed = phase { phase = .editing }
    }
}
