import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the tree, the open branch and the questions in dark, light and at a large text size, on two phone widths. The checks are on the
/// header's height, which must not change between states; the pictures are written only when TRUNK_SNAPSHOTS names a folder (pass it as
/// TEST_RUNNER_TRUNK_SNAPSHOTS), for a person to look at.
@MainActor
final class TrunkSnapshotTests: XCTestCase {
    private struct Look {
        let name: String
        let theme: Theme
        var type = DynamicTypeSize.large
        var width: CGFloat = 402
    }

    private let looks = [
        Look(name: "dark", theme: .hive), Look(name: "light", theme: .hiveLight), Look(name: "narrow", theme: .hive, width: 375),
        Look(name: "large", theme: .hive, type: .accessibility2),
    ]

    private func terminal(_ name: String) -> SessionTerminal {
        SessionTerminal(address: "t-\(name)", name: name, role: "shell", status: nil, machine: "local", reportKind: nil, reportMsg: nil)
    }

    private func agent(_ name: String, driver: String) -> SessionAgent {
        SessionAgent(name: name, driver: driver, view: "conversation", state: "running", status: nil, terminal: nil, activeAtMs: 1)
    }

    private var sample: Snapshot {
        var pantry = session("local/s-1", name: "Pantry search by ingredient alias", repo: "acme/recipes")
        pantry.agents = [agent("claude", driver: "claude"), agent("reviewer", driver: "codex")]
        pantry.terminals = [terminal("dev server"), terminal("cargo watch")]
        pantry.branch = "pantry-alias-search"
        pantry.pr = PullRequest(number: 412, state: "open", draft: false, checks: "passing")
        var export = session("local/s-2", name: "Move grocery list export to a background job", repo: "acme/meal-planner")
        export.agents = [agent("claude", driver: "claude")]
        var trim = session("local/s-3", name: "Trim noisy log lines in CI", repo: "acme/recipes", state: "stopped")
        trim.agents = [agent("pi", driver: "pi")]
        trim.terminals = [terminal("shell")]
        var ocr = session("attic/s-4", name: "Nutrition label OCR backfill", repo: "acme/label-ocr", machine: "attic", stale: true)
        ocr.terminals = [terminal("ocr batch"), terminal("shell")]
        let question = NeedsYouItem(
            id: "request:local/s-1:reviewer:r1", source: .conversationQuestion, machine: "local", session: "local/s-1", title: "Pantry search by ingredient alias", repo: "acme/recipes", terminal: nil, agent: "reviewer",
            question: "Should search match aliases, or only the ingredient name?",
            options: [NeedsYouOption(label: "Name and aliases", detail: "\"scallion\" finds green onion", answer: nil), NeedsYouOption(label: "Name only", detail: "Exact names, as today", answer: nil)],
            header: nil, multi: false, other: false, atMs: Int64(Date().timeIntervalSince1970 * 1000) - 120_000)
        return Snapshot(asOfMs: 1, sessions: [pantry, export, trim, ocr], machines: [], looseTerminals: [LooseTerminal(address: "t9", name: "htop", machine: "local", status: nil)], needsYou: [question])
    }

    private func store() async -> HubStore {
        let hub = FakeHub()
        let store = hub.makeStore()
        hub.listener?.onSnapshot(snapshot: sample)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: true))
        await flush()
        return store
    }

    private func shoot(_ name: String, _ look: Look, _ store: HubStore, nav: AppNavigation = AppNavigation(), fitted: Bool = false, _ view: some View) throws -> CGSize {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "trunk-snapshots"))
        defaults.removePersistentDomain(forName: "trunk-snapshots")
        let devices = DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("trunk-\(UUID().uuidString).json")))
        let styled = view
            .environment(store).environment(nav).environment(devices).environment(TrunkMemory(defaults: defaults))
            .environment(\.theme, look.theme).dynamicTypeSize(look.type).tint(look.theme.color("accent"))
        return draw(styled, in: CGSize(width: look.width, height: 874), fitted: fitted, style: look.theme.isLight ? .light : .dark, folder: "TRUNK_SNAPSHOTS", name: "\(name)-\(look.name)").size
    }

    func testTheTreeAndItsQuestionsDraw() async throws {
        let store = await store()
        for look in looks {
            _ = try shoot("tree", look, store, TrunkScreen())
            let nav = AppNavigation()
            nav.onlyNeedsYou = true
            _ = try shoot("needs-you", look, store, nav: nav, TrunkScreen())
        }
    }

    func testTheHeaderIsOneRowOfTheSameHeightInEveryState() async throws {
        let store = await store()
        let session = try XCTUnwrap(store.snapshot.sessions.first)
        for look in looks {
            var heights: Set<CGFloat> = []
            for (name, isOpen, asks) in [("closed", false, false), ("asks", false, true), ("open", true, true)] {
                let header = BranchHeader(
                    program: "terminal", title: "dev server", detail: session.name, spoken: "dev server", isOpen: .constant(isOpen), showAsking: asks ? {} : nil
                ) { Color.clear.frame(width: 44, height: 44) }
                heights.insert(try shoot("header-\(name)", look, store, fitted: true, header).height)
            }
            XCTAssertEqual(heights.count, 1, "\(look.name): \(heights)")
            XCTAssertEqual(heights.first ?? 0, 44, accuracy: 0.5, "one row of 44 pt, also with large text")
        }
    }

    func testTheOpenBranchDraws() async throws {
        let store = await store()
        let session = try XCTUnwrap(store.snapshot.sessions.first)
        let parts = sessionParts(session: session, needsYou: store.needsYou)
        XCTAssertEqual(parts.map(\.name), ["claude", "reviewer", "dev server", "cargo watch"])
        for look in looks {
            _ = try shoot("branch", look, store, BranchPanel(session: session, parts: parts, shown: "terminal:t-dev server", machine: "studio") { _ in })
        }
    }
}
