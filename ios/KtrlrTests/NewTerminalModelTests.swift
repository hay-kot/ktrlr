import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class NewTerminalModelTests: XCTestCase {
    private let api = TerminalFolder(label: "acme/api", path: "/srv/api")

    private func machine(_ name: String) -> Machine {
        Machine(name: name, link: "connected", error: nil, lastSeenMs: nil, version: nil, target: nil, stale: false, asOfMs: nil)
    }

    private func rig(link: LinkState = .connected(kex: "k", postQuantum: false)) -> (FakeHub, HubStore) {
        let hub = FakeHub(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [machine("local"), machine("box")], looseTerminals: [], needsYou: []), link: link)
        hub.folders = ["local": NewTerminalFolders(machine: "local", folders: [terminalHomeFolder(), api], reposError: nil)]
        let store = HubStore { listener in
            hub.listener = listener
            return hub
        }
        return (hub, store)
    }

    func testItStartsAtHomeAndHandsTheTerminalBack() async {
        let (hub, store) = rig()
        let model = NewTerminalModel(store: store, lastMachine: "gone")
        XCTAssertEqual(model.machine, "local", "a machine that is no longer linked falls back to the hub")
        let terminal = StartedTerminal(address: "t9", name: "zsh")
        hub.startResult = .success(terminal)
        await model.start()
        XCTAssertEqual(hub.startedTerminals, [["local", nil]])
        XCTAssertEqual(model.phase, .started(terminal))
    }

    func testAnotherMachineGoesBackToHomeAndStillStartsWhenItsFoldersCannotBeRead() async {
        let (hub, store) = rig()
        let model = NewTerminalModel(store: store, lastMachine: nil)
        await model.load()
        model.folder = api
        await model.pick(machine: "box")
        XCTAssertEqual(model.folder, terminalHomeFolder(), "a path of the hub means nothing on box")
        XCTAssertEqual(model.loadError, "box did not answer")
        await model.start()
        XCTAssertEqual(hub.startedTerminals, [["box", nil]])
    }

    func testAFailedStartShowsWhyAndAnotherFolderClearsIt() async {
        let (hub, store) = rig()
        let model = NewTerminalModel(store: store, lastMachine: nil)
        hub.startResult = .failure(.Failed(kind: "spawn_failed", message: "No shell could start in /nope on Hub."))
        model.folder = TerminalFolder(label: "/nope", path: "/nope")
        await model.start()
        XCTAssertEqual(model.phase, .failed("No shell could start in /nope on Hub."))
        model.folder = api
        XCTAssertEqual(model.phase, .editing)
    }

    func testNothingIsSentWhileTheHubIsAway() async {
        let (hub, store) = rig(link: .offline(reason: "gone"))
        let model = NewTerminalModel(store: store, lastMachine: nil)
        XCTAssertFalse(model.canStart)
        await model.start()
        XCTAssertEqual(hub.startedTerminals, [])
        XCTAssertEqual(model.phase, .editing)
    }
}
