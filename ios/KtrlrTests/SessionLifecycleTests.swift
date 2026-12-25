import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

@MainActor
final class SessionLifecycleTests: XCTestCase {
    private func live(_ hub: FakeHub) async -> HubStore {
        let store = hub.makeStore()
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        return store
    }

    private func until(_ what: String, _ condition: () -> Bool) async {
        while !condition() { await Task.yield() }
    }

    private let atRisk = RecycleRisk(owned: true, branch: "feat/x", dirty: [" M src/lib.rs", "?? notes.md"], unpushed: ["abc1234 wip"], reason: nil)

    func testEachStateOffersItsActionsAndOnlyTheDestructiveOnesAreMarked() {
        let cases: [(state: String, refuses: [String], stale: Bool, want: [SessionAction])] = [
            ("active", [], false, [.rename, .stop, .recycle]),
            ("stopped", [], false, [.start, .rename, .recycle]),
            ("creating", [], false, []),
            ("failed", [], false, []),
            ("active", ["session.recycle"], false, [.rename, .stop]),
            ("active", [], true, []),
        ]
        for row in cases {
            let offered = sessionActions(session: session("local/s-1", name: "api", stale: row.stale, state: row.state, refuses: row.refuses))
            XCTAssertEqual(offered, row.want, "\(row.state) refuses=\(row.refuses) stale=\(row.stale)")
        }
    }

    func testStartRunsAtOnceAndStopWaitsForItsConfirmation() async {
        let hub = FakeHub()
        let store = await live(hub)
        let lifecycle = SessionLifecycle()

        lifecycle.choose(.stop, for: session("local/s-1", name: "api"), store: store)
        await flush()
        XCTAssertEqual(lifecycle.stopping?.id, "local/s-1")
        XCTAssertEqual(hub.lifecycleCalls, [], "a tap on Stop sends nothing until it is confirmed")
        await lifecycle.run(.stop, on: lifecycle.stopping!, store: store)
        XCTAssertEqual(hub.lifecycleCalls, [.run("local/s-1", .stop)])

        lifecycle.choose(.start, for: session("local/s-2", name: "docs", state: "stopped"), store: store)
        await until("the start is sent") { hub.lifecycleCalls.count == 2 }
        XCTAssertEqual(hub.lifecycleCalls.last, .run("local/s-2", .start))
        XCTAssertNil(lifecycle.failure)
    }

    func testARecycleChecksFirstAndWorkAtRiskIsRefusedWithItsLists() async {
        let hub = FakeHub()
        hub.risk = atRisk
        let store = await live(hub)
        let lifecycle = SessionLifecycle()

        lifecycle.choose(.recycle, for: session("local/s-1", name: "api"), store: store)
        XCTAssertEqual(lifecycle.recycleStep, .checking)
        await until("the risk is read") { lifecycle.recycleStep != .checking }
        XCTAssertEqual(lifecycle.recycleStep, .refused(atRisk))
        XCTAssertEqual(RiskSection.sections(of: atRisk), [RiskSection(title: "Changed files (2)", lines: atRisk.dirty), RiskSection(title: "Unpushed commits (1)", lines: atRisk.unpushed)])

        await lifecycle.recycle(store: store)
        XCTAssertEqual(hub.lifecycleCalls, [.risk("local/s-1")], "a refused recycle has no way to go on")
    }

    func testACleanCheckoutRecyclesAfterTheConfirmAndClosesItsScreen() async {
        let hub = FakeHub()
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        var closed: [String] = []
        lifecycle.onRecycled = { closed.append($0) }

        lifecycle.choose(.recycle, for: session("local/s-1", name: "api"), store: store)
        await until("the risk is read") { lifecycle.recycleStep != .checking }
        XCTAssertEqual(lifecycle.recycleStep, .confirm(hub.risk))
        XCTAssertEqual(hub.lifecycleCalls, [.risk("local/s-1")], "nothing is recycled before the confirm")

        await lifecycle.recycle(store: store)
        XCTAssertEqual(hub.lifecycleCalls, [.risk("local/s-1"), .recycle("local/s-1")])
        XCTAssertNil(lifecycle.recycling)
        XCTAssertEqual(closed, ["local/s-1"])
    }

    func testWorkMadeAfterTheCheckStillRefusesTheRecycle() async {
        let hub = FakeHub()
        hub.recycleOutcome = .refused(risk: atRisk)
        let store = await live(hub)
        let lifecycle = SessionLifecycle()

        lifecycle.choose(.recycle, for: session("local/s-1", name: "api"), store: store)
        await until("the risk is read") { lifecycle.recycleStep != .checking }
        await lifecycle.recycle(store: store)
        XCTAssertEqual(lifecycle.recycleStep, .refused(atRisk))
        XCTAssertNotNil(lifecycle.recycling, "the sheet stays open on the lists")
    }

    func testAFolderOfThePersonsOwnAndAChatAreNeverRefused() {
        let own = RecycleRisk(owned: false, branch: "main", dirty: [" M a.rs"], unpushed: [], reason: nil)
        XCTAssertEqual(RecycleStep.after(own), .confirm(own))
        XCTAssertEqual(RecycleBody.allClear(own), "Its folder is yours and stays as it is.")
        let chat = RecycleRisk(owned: false, branch: nil, dirty: [], unpushed: [], reason: "a chat has no checkout")
        XCTAssertEqual(RecycleStep.after(chat), .confirm(chat))
        XCTAssertEqual(RecycleBody.allClear(chat), "This session has no checkout, so nothing can be lost.")
    }

    func testRenameSendsTheTrimmedNameAndSkipsABlankOrUnchangedOne() async {
        let hub = FakeHub()
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        let api = session("local/s-1", name: "api")

        for unchanged in ["api", "   ", ""] {
            lifecycle.choose(.rename, for: api, store: store)
            XCTAssertEqual(lifecycle.newName, "api", "the field starts with the current name")
            lifecycle.newName = unchanged
            XCTAssertNil(lifecycle.saveRename(store: store))
            XCTAssertNil(lifecycle.renaming)
        }
        lifecycle.choose(.rename, for: api, store: store)
        lifecycle.newName = "other"
        lifecycle.cancelRename()
        XCTAssertNil(lifecycle.saveRename(store: store), "the old name stays")
        XCTAssertEqual(hub.lifecycleCalls, [])

        let rows: [(ActionRow, FakeHub.LifecycleCall)] = [
            (.session("local/s-1"), .rename("local/s-1", "api v2")),
            (.part(session: "local/s-1", part: "agent:pi"), .renamePart("local/s-1", "agent:pi", "api v2")),
            (.terminal(address: "box/t9", machine: "box"), .renameTerminal("box", "box/t9", "api v2")),
        ]
        for (row, call) in rows {
            lifecycle.startRename(row, name: "api")
            lifecycle.newName = "  api v2 "
            await lifecycle.saveRename(store: store)?.value
            XCTAssertEqual(hub.lifecycleCalls.last, call)
            XCTAssertEqual(lifecycle.name(of: row, "from the hub"), "from the hub", "the hub's name shows again once the call is over")
        }
    }

    func testAPartClosesOnlyAfterItsQuestionAndAChatsLastAgentSaysThatTheChatEnds() async {
        let hub = FakeHub()
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        var chat = session("local/c-1", name: "Weekly plan")
        chat.kind = "chat"
        chat.agents = [SessionAgent(name: "claude", driver: "claude", view: "conversation", state: "running", status: nil, terminal: nil, activeAtMs: nil)]
        let agent = sessionParts(session: chat, needsYou: [])[0]

        lifecycle.askToClose(agent, of: chat)
        XCTAssertEqual(hub.lifecycleCalls, [], "nothing closes before the answer")
        XCTAssertEqual(lifecycle.closing?.question.confirm, "End chat")
        XCTAssertEqual(lifecycle.closing?.name, "Weekly plan", "it names what ends: the chat")
        await lifecycle.close(lifecycle.closing!, store: store)
        XCTAssertEqual(hub.lifecycleCalls, [.closePart("local/c-1", "agent:claude")])
    }

    func testAFailureIsShownWithTheDaemonsWordsAndNothingIsSentOffline() async {
        let hub = FakeHub()
        hub.lifecycleError = .Failed(kind: "conflict", message: "session api is not active")
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        let target = SessionLifecycle.Target(id: "local/s-1", name: "api")

        await lifecycle.run(.stop, on: target, store: store)
        XCTAssertEqual(lifecycle.failure, SessionLifecycle.Failure(title: "Couldn't stop the session", name: "api", message: "Session api is not active. Nothing changed."))
        XCTAssertTrue(lifecycle.busy.isEmpty)

        hub.listener?.onLink(link: .reconnecting)
        await flush()
        lifecycle.failure = nil
        await lifecycle.run(.stop, on: target, store: store)
        XCTAssertEqual(hub.lifecycleCalls.count, 1, "offline: nothing is sent or queued")
        XCTAssertEqual(lifecycle.failure?.message, "The hub is not connected.")
    }

    func testAStopThatCameBeforeTheSessionRunsSaysThatTheStartGoesOn() async {
        let target = SessionLifecycle.Target(id: "local/s-1", name: "api")
        for state in ["stopped", "creating"] {
            let hub = FakeHub()
            hub.lifecycleError = .Failed(kind: "conflict", message: "session local/s-1 is \(state)")
            let store = await live(hub)
            let lifecycle = SessionLifecycle()

            await lifecycle.run(.stop, on: target, store: store)
            XCTAssertEqual(lifecycle.failure?.title, "Couldn't stop the session", state)
            XCTAssertEqual(lifecycle.failure?.message, "It is not running yet, or it has already stopped. If it is starting, it goes on: stop it again once it runs.", state)
            XCTAssertNil(lifecycle.failure?.retry, "\(state): the rows still say stopped, which Try again would take for a stop that worked")
        }

        let hub = FakeHub()
        hub.lifecycleError = .Failed(kind: "conflict", message: "session local/s-1 is stopped")
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        await lifecycle.run(.recycle, on: target, store: store)
        XCTAssertEqual(lifecycle.failure?.message, "Session local/s-1 is stopped. Nothing changed.", "only a stop can meet a start this way")
    }

    func testTryAgainReadsTheHubFirstAndSendsOnlyWhatDidNotHappen() async {
        let target = SessionLifecycle.Target(id: "local/s-1", name: "api")
        let loose = LooseTerminal(address: "box/t9", name: "zsh", machine: "box", status: nil, held: nil)
        let question = closeTerminalQuestion(name: "zsh")
        let closing = SessionLifecycle.Closing(row: .terminal(address: "box/t9", machine: "box"), name: "zsh", place: "", question: question)
        let rows: [(String, happened: [Session], not: [Session], (SessionLifecycle, HubStore) async -> Void)] = [
            ("stop", [session("local/s-1", name: "api", state: "stopped")], [session("local/s-1", name: "api")], { await $0.run(.stop, on: target, store: $1) }),
            ("start", [session("local/s-1", name: "api")], [session("local/s-1", name: "api", state: "stopped")], { await $0.run(.start, on: target, store: $1) }),
            ("rename", [session("local/s-1", name: "web")], [session("local/s-1", name: "api")], {
                $0.startRename(.session("local/s-1"), name: "api")
                $0.newName = "web"
                await $0.saveRename(store: $1)?.value
            }),
            ("close", [], [session("local/s-1", name: "api")], { await $0.close(closing, store: $1) }),
        ]
        for (name, happened, not, act) in rows {
            for (sessions, sent) in [(happened, 1), (not, 2)] {
                let hub = FakeHub()
                hub.lifecycleError = .Failed(kind: "unanswered", message: "the hub closed the connection")
                let store = await live(hub)
                let lifecycle = SessionLifecycle()
                var closed = 0
                lifecycle.onClosed = { _ in closed += 1 }
                await act(lifecycle, store)
                XCTAssertEqual(lifecycle.failure?.message, "The hub closed the connection. It may still have happened.", name)

                let retry = lifecycle.failure?.retry
                lifecycle.closeSheet()
                hub.refreshError = .Failed(kind: "unavailable", message: "the hub is not connected")
                retry?()
                await until("the read failed") { lifecycle.failure != nil }
                XCTAssertEqual(hub.lifecycleCalls.count, 1, "\(name): nothing is sent while nobody knows")
                XCTAssertEqual(lifecycle.failure?.message, "The hub closed the connection. It may still have happened.", name)

                lifecycle.closeSheet()
                hub.refreshError = nil
                hub.lifecycleError = nil
                hub.current.sessions = sessions
                hub.current.looseTerminals = name == "close" && sent == 2 ? [loose] : []
                retry?()
                await until("the rows were read") { hub.refreshes == 2 }
                await until("the retry is over") { lifecycle.busy.isEmpty && (hub.lifecycleCalls.count == sent) && (name != "close" || closed == 1) }
                await flush()
                XCTAssertEqual(hub.lifecycleCalls.count, sent, name)
                XCTAssertNil(lifecycle.failure, name)
            }
        }
    }

    func testANewPartThatGotNoAnswerIsLookedForBeforeItStartsAgain() async throws {
        func shell(_ address: String) -> SessionTerminal {
            SessionTerminal(address: address, name: address, role: "", status: nil, machine: "local", reportKind: nil, reportMsg: nil)
        }
        var api = session("local/s-1", name: "api")
        api.terminals = [shell("t1")]
        for came in [true, false] {
            let hub = FakeHub()
            hub.current.sessions = [api]
            hub.lifecycleError = .Failed(kind: "unanswered", message: "the hub closed the connection")
            let store = await live(hub)
            let lifecycle = SessionLifecycle()
            do {
                _ = try await lifecycle.add(.terminal, to: api, store: store)
                XCTFail("the start got no answer")
            } catch { XCTAssertTrue(error.mayHaveHappened) }

            hub.lifecycleError = nil
            if came { hub.current.sessions[0].terminals.append(shell("t2")) }
            let part = try await lifecycle.add(.terminal, to: api, store: store)
            XCTAssertEqual(part, came ? "terminal:t2" : "terminal:t9")
            XCTAssertEqual(hub.lifecycleCalls.count, came ? 1 : 2)
        }
    }

    func testAFailureOverARecycleClosesAlone() async {
        let hub = FakeHub()
        let store = await live(hub)
        let lifecycle = SessionLifecycle()
        lifecycle.choose(.recycle, for: session("local/s-1", name: "api"), store: store)
        await until("the risk is read") { lifecycle.recycleStep != .checking }
        lifecycle.failure = SessionLifecycle.Failure(title: "Couldn't rename it", name: "docs", message: "no")
        lifecycle.closeSheet()
        XCTAssertEqual(lifecycle.sheet?.id, "recycle")
    }

    func testTryAgainAfterARecycleWithNoAnswerClosesWhenTheSessionIsGoneAndChecksAgainWhenNot() async {
        for isGone in [true, false] {
            let hub = FakeHub()
            let store = await live(hub)
            let lifecycle = SessionLifecycle()
            var recycled: [String] = []
            lifecycle.onRecycled = { recycled.append($0) }
            let api = session("local/s-1", name: "api")
            lifecycle.choose(.recycle, for: api, store: store)
            await until("the risk is read") { lifecycle.recycleStep != .checking }
            hub.lifecycleError = .Failed(kind: "unanswered", message: "the hub did not answer")
            await lifecycle.recycle(store: store)
            XCTAssertEqual(lifecycle.recycleStep, .failed("The hub did not answer. It may still have happened."))

            hub.lifecycleError = nil
            hub.current.sessions = isGone ? [] : [api]
            await lifecycle.recycleAgain(lifecycle.recycling!, store: store)
            XCTAssertEqual(recycled, isGone ? ["local/s-1"] : [])
            XCTAssertEqual(lifecycle.recycling == nil, isGone)
            XCTAssertEqual(hub.lifecycleCalls.filter { $0 == .recycle("local/s-1") }.count, 1, "it never recycles again by itself")
            if !isGone { XCTAssertEqual(lifecycle.recycleStep, .confirm(hub.risk)) }
        }
    }

    /// Draws the sheet's steps. The pictures are written only when LIFECYCLE_SNAPSHOTS names a folder (pass it as
    /// TEST_RUNNER_LIFECYCLE_SNAPSHOTS).
    func testTheRecycleSheetDrawsEachStep() throws {
        let clean = RecycleRisk(owned: true, branch: "main", dirty: [], unpushed: [], reason: nil)
        let steps: [(String, RecycleStep)] = [("checking", .checking), ("confirm", .confirm(clean)), ("refused", .refused(atRisk)), ("failed", .failed("the hub is not connected"))]
        for (name, step) in steps {
            let view = VStack(alignment: .leading, spacing: 16) { RecycleBody(step: step) }
                .padding(20)
                .frame(width: 390, alignment: .leading)
                .environment(\.theme, .hive)
            let renderer = ImageRenderer(content: view)
            renderer.scale = 2
            let image = try XCTUnwrap(renderer.uiImage, name)
            XCTAssertGreaterThan(image.size.height, 20, name)
            if let folder = ProcessInfo.processInfo.environment["LIFECYCLE_SNAPSHOTS"] {
                try image.pngData()?.write(to: URL(fileURLWithPath: folder).appendingPathComponent("recycle-\(name).png"))
            }
        }
    }
}
