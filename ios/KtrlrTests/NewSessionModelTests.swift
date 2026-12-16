import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class NewSessionModelTests: XCTestCase {
    private let api = RepoChoice(machine: "local", label: "acme/api", remote: "git@example.com:acme/api.git", path: nil)
    private let web = RepoChoice(machine: "local", label: "acme/web", remote: "git@example.com:acme/web.git", path: nil)

    private func flush() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    private func machine(_ name: String, link: String = "connected") -> Machine {
        Machine(name: name, link: link, error: nil, lastSeenMs: nil, version: nil, target: nil, stale: false, asOfMs: nil)
    }

    private func choices(_ machine: String, repos: [RepoChoice]) -> NewSessionChoices {
        NewSessionChoices(
            machine: machine, repos: repos, reposError: nil, workspaces: [], workspacesError: nil,
            agents: [AgentChoice(command: "claude", name: "Claude"), AgentChoice(command: "codex --no-daemon", name: "Codex")], agentsError: nil)
    }

    /// A connected store over a fake hub that has the hub and one linked machine.
    private func rig(sessions: [Session] = []) async -> (FakeHub, HubStore) {
        let snapshot = Snapshot(asOfMs: 1, sessions: sessions, machines: [machine("local"), machine("box")], looseTerminals: [], needsYou: [])
        let hub = FakeHub(snapshot: snapshot, link: .connected(kex: "k", postQuantum: false))
        hub.choices = ["local": choices("local", repos: [api, web]), "box": choices("box", repos: [RepoChoice(machine: "box", label: "acme/api", remote: api.remote, path: "/srv/api")])]
        let store = HubStore { listener in
            hub.listener = listener
            return hub
        }
        return (hub, store)
    }

    private func push(_ hub: FakeHub, _ sessions: [Session]) async {
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 2, sessions: sessions, machines: hub.current.machines, looseTerminals: [], needsYou: []))
        await flush()
    }

    private func created(_ state: String) -> Session {
        Session(id: "local/s-9", name: "fix-it", machine: "local", kind: "code", state: state, status: nil, repo: "acme/api", workspace: nil, branch: nil, tags: [], terminals: [], agents: [], pr: nil, refuses: [], updatedMs: 0, stale: false)
    }

    func testItOpensOnTheLastMachineAndItsMostRecentRepository() async {
        let (_, store) = await rig()
        let model = NewSessionModel(store: store, lastMachine: "box")
        XCTAssertEqual(model.machine, "box")
        XCTAssertTrue(model.isLoading)
        await model.load()
        XCTAssertEqual(model.repo?.path, "/srv/api")
        XCTAssertEqual(model.defaultName, "api")
        XCTAssertNil(model.agent, "the machine's default agent unless the person picks one")

        let fresh = NewSessionModel(store: store, lastMachine: "gone")
        XCTAssertEqual(fresh.machine, "local", "a machine that is no longer linked falls back to the hub")
    }

    func testAnotherMachineKeepsTheRepositoryWhenItHasItAndSaysWhyWhenItCannotBeRead() async {
        let (hub, store) = await rig()
        let model = NewSessionModel(store: store, lastMachine: nil)
        await model.load()
        model.repo = web
        await model.pick(machine: "box")
        XCTAssertEqual(model.repo?.label, "acme/api", "box has no acme/web, so its first repository is picked")
        await model.pick(machine: "local")
        XCTAssertEqual(model.repo, api, "the same remote on the new machine stays picked")

        hub.choices["box"] = nil
        await model.pick(machine: "box")
        XCTAssertEqual(model.loadError, "box did not answer")
        XCTAssertNil(model.repo)
        XCTAssertFalse(model.canCreate)
    }

    func testCreateWaitsForTheSessionToRunThenHandsItsIdBack() async {
        let (hub, store) = await rig()
        let model = NewSessionModel(store: store, lastMachine: nil)
        await model.load()
        model.prompt = "Fix it"
        XCTAssertTrue(model.canCreate)
        hub.createResult = .success(CreatedSession(id: "local/s-9", runId: "local/r-1"))

        await model.create()
        XCTAssertEqual(hub.created.map(\.prompt), ["Fix it"])
        XCTAssertEqual(model.phase, .creating(CreatedSession(id: "local/s-9", runId: "local/r-1")), "the session is not in a snapshot yet")
        XCTAssertFalse(model.canCreate, "a second tap sends nothing")

        await push(hub, [created("creating")])
        await model.settle()
        XCTAssertTrue(model.isBusy)
        await push(hub, [created("active")])
        await model.settle()
        XCTAssertEqual(model.phase, .started("local/s-9"))
    }

    func testAPastConversationIsSentAndAnotherPlaceOrAgentDropsIt() async throws {
        let (hub, store) = await rig()
        let choice = PastChoice(id: "c-1", title: "Tidy the config", branch: nil, turns: nil, updatedMs: 0, runningIn: nil)
        hub.past = PastConversations(agent: "Claude", conversations: [choice], note: nil)
        let model = NewSessionModel(store: store, lastMachine: nil)
        XCTAssertFalse(model.canListPast, "no repository is picked yet")
        await model.load()
        XCTAssertTrue(model.canListPast)
        let past = try await model.pastConversations(query: "tidy")
        XCTAssertEqual(hub.pastAsked.map(\.query), ["tidy"])
        XCTAssertEqual(hub.pastAsked.first?.form.repo, api)

        let changes: [(String, (NewSessionModel) -> Void)] = [
            ("repository", { $0.repo = self.web }), ("agent", { $0.agent = "claude" }), ("kind", { $0.mode = .chat }),
        ]
        for (what, change) in changes {
            model.resume = past.conversations[0]
            change(model)
            XCTAssertNil(model.resume, "another \(what) has other conversations")
        }
        model.mode = .code
        model.resume = past.conversations[0]
        await model.pick(machine: "box")
        XCTAssertNil(model.resume, "another machine has other conversations")

        model.resume = past.conversations[0]
        model.prompt = ""
        XCTAssertEqual(model.defaultName, "tidy-the-config")
        hub.createResult = .success(CreatedSession(id: "box/s-9", runId: nil))
        await model.create()
        XCTAssertEqual(hub.created.map(\.resume?.id), ["c-1"])
    }

    func testAFailedCreateShowsTheRunsReasonAndAnEditClearsIt() async {
        let (hub, store) = await rig()
        let model = NewSessionModel(store: store, lastMachine: nil)
        await model.load()
        model.name = "fix-it"
        hub.createResult = .success(CreatedSession(id: "local/s-9", runId: "local/r-1"))
        hub.failure = "git clone: repository not found"
        await model.create()
        await push(hub, [created("failed")])
        await model.settle()
        guard case .failed(let message) = model.phase else { return XCTFail("\(model.phase)") }
        XCTAssertTrue(message.contains("git clone: repository not found"), message)
        guard case .problem = model.check else { return XCTFail("the failed session keeps the name, so the same name is taken") }

        model.name = "fix-it-2"
        XCTAssertEqual(model.phase, .editing)
        XCTAssertTrue(model.canCreate)
    }

    func testARefusedCreateShowsTheDaemonsWords() async {
        let (hub, store) = await rig()
        let model = NewSessionModel(store: store, lastMachine: nil)
        await model.load()
        hub.createResult = .failure(.Failed(kind: "invalid", message: "remote is not a git repository"))
        await model.create()
        XCTAssertEqual(model.phase, .failed("remote is not a git repository"))
    }
}
