import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the tree, the sidebar, the Needs you page, the open branch and the questions in dark, light and at a large text size, on two phone widths. The checks are on the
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

    private func chat(_ id: String, _ name: String, in workspace: String, driver: String = "claude") -> Session {
        var chat = session(id, name: name, repo: "")
        chat.kind = "chat"
        chat.workspace = "local/workspace/\(workspace)"
        chat.agents = [agent(driver, driver: driver)]
        return chat
    }

    private func stopped(_ id: String, _ name: String, _ repo: String) -> Session {
        var stopped = session(id, name: name, repo: repo, state: "stopped")
        stopped.terminals = [terminal("shell")]
        return stopped
    }

    /// One computer as a person really has it: most of its sessions are stopped.
    private var oneMachine: Snapshot {
        var pantry = session("local/s-1", name: "Pantry search by ingredient alias", repo: "acme/recipes")
        pantry.agents = [agent("claude", driver: "claude"), agent("reviewer", driver: "codex")]
        pantry.terminals = [terminal("dev server")]
        pantry.branch = "pantry-alias-search"
        pantry.pr = PullRequest(number: 412, state: "open", draft: false, checks: "passing")
        let sessions = [
            pantry, chat("local/s-2", "Kitchen Manager", in: "planning:planning"), chat("local/s-3", "Spool holder", in: "workshop:3d-printing", driver: "codex"),
            stopped("local/s-4", "Trim noisy log lines in CI", "acme/recipes"), stopped("local/s-5", "Cycle menu exploration", "acme/recipes"), stopped("local/s-6", "Sign in with a passkey", "acme/recipes"),
            stopped("local/s-7", "Import from a photo", "acme/recipes"), stopped("local/s-8", "Weekly plan sync", "acme/meal-planner"), stopped("local/s-9", "Move grocery list export to a job", "acme/meal-planner"),
            stopped("local/s-10", "Reset the trainer", "acme/training-assistant"),
        ]
        let loose = ["zsh", "npm run dev", "htop"].enumerated().map { LooseTerminal(address: "t-loose-\($0)", name: $1, machine: "local", status: nil) }
        let names = [WorkspaceName(id: "local/workspace/planning:planning", name: "Planner"), WorkspaceName(id: "local/workspace/workshop:3d-printing", name: "3D Printing")]
        return Snapshot(asOfMs: 1, sessions: sessions, machines: [machine("local")], looseTerminals: loose, workspaces: names, needsYou: [question])
    }

    private var question: NeedsYouItem {
        NeedsYouItem(
            id: "request:local/s-1:reviewer:r1", source: .conversationQuestion, machine: "local", session: "local/s-1", title: "Pantry search by ingredient alias", repo: "acme/recipes", terminal: nil, agent: "reviewer",
            question: "Should search match aliases, or only the ingredient name?",
            options: [NeedsYouOption(label: "Name and aliases", detail: "\"scallion\" finds green onion", answer: nil), NeedsYouOption(label: "Name only", detail: "Exact names, as today", answer: nil)],
            header: nil, multi: false, other: false, atMs: Int64(Date().timeIntervalSince1970 * 1000) - 120_000)
    }

    /// The same with a second computer, and a third that cannot be reached.
    private var threeMachines: Snapshot {
        var all = oneMachine
        var sync = session("forge/s-1", name: "Nightly sync worker", repo: "acme/meal-planner", machine: "forge")
        sync.agents = [agent("pi", driver: "pi")]
        var ocr = session("attic/s-4", name: "Nutrition label OCR backfill", repo: "acme/label-ocr", machine: "attic", stale: true)
        ocr.terminals = [terminal("ocr batch"), terminal("shell")]
        all.sessions += [sync, ocr]
        all.machines = [machine("local"), machine("forge"), machine("attic", link: "offline")]
        return all
    }

    private func store(_ snapshot: Snapshot? = nil) async -> HubStore {
        let hub = FakeHub()
        let store = hub.makeStore()
        hub.listener?.onSnapshot(snapshot: snapshot ?? oneMachine)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: true))
        await flush()
        return store
    }

    private func shoot(_ name: String, _ look: Look, _ store: HubStore, nav: AppNavigation = AppNavigation(), open: [String] = [], folded: [String] = [], fitted: Bool = false, _ view: some View) throws -> CGSize {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "trunk-snapshots"))
        defaults.removePersistentDomain(forName: "trunk-snapshots")
        let devices = DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("trunk-\(UUID().uuidString).json")))
        let memory = TrunkMemory(defaults: defaults)
        open.forEach { memory.setFolded(false, $0) }
        folded.forEach { memory.setFolded(true, $0) }
        let styled = view
            .environment(store).environment(nav).environment(devices).environment(memory)
            .environment(\.theme, look.theme).dynamicTypeSize(look.type).tint(look.theme.color("accent"))
        return draw(styled, in: CGSize(width: look.width, height: 874), fitted: fitted, style: look.theme.isLight ? .light : .dark, folder: "TRUNK_SNAPSHOTS", name: "\(name)-\(look.name)").size
    }

    func testTheTreeAndItsQuestionsDraw() async throws {
        let store = await store()
        for look in looks {
            _ = try shoot("tree", look, store, TrunkScreen())
            _ = try shoot("needs-you", look, store, NeedsYouScreen())
            _ = try shoot("stopped-open", look, store, open: ["stopped:local/repo:acme/recipes"], TrunkScreen())
            _ = try shoot("filtered", look, store, TreeList(sections: trunk(snapshot: store.snapshot, query: "re"), filter: "re", lifecycle: SessionLifecycle()))
        }
    }

    func testTheSidebarDraws() async throws {
        let store = await store()
        for look in looks {
            let nav = AppNavigation()
            nav.openSidebar()
            _ = try shoot("sidebar", look, store, nav: nav, SidebarHost { TrunkScreen() })
            _ = try shoot("sidebar-closed", look, store, SidebarHost { TrunkScreen() })
        }
    }

    func testTheNeedsYouPageDrawsEmptyWhenNothingWaits() async throws {
        var calm = oneMachine
        calm.needsYou = []
        let store = await store(calm)
        for look in looks {
            _ = try shoot("needs-you-empty", look, store, NeedsYouScreen())
        }
    }

    func testTheFailureSheetDraws() async throws {
        let store = await store()
        let failure = SessionLifecycle.Failure(title: "Couldn't stop the session", name: "Pantry search by ingredient alias", message: actionFailure(kind: "unanswered", message: "the hub did not answer"), retry: {})
        for look in looks {
            _ = try shoot("failure", look, store, LifecycleSheet(sheet: .failed(failure), lifecycle: SessionLifecycle()))
        }
    }

    func testTheTreeOfSeveralMachinesDraws() async throws {
        let store = await store(threeMachines)
        for look in looks {
            _ = try shoot("machines", look, store, TrunkScreen())
            // The offline machine comes last, so the rows over it are folded to bring it into the picture.
            _ = try shoot("machines-offline", look, store, folded: ["section:Chats", "local/s-1"], TrunkScreen())
        }
    }

    func testTheMachinesOfSettingsDraw() async throws {
        let store = await store(threeMachines)
        for look in looks {
            _ = try shoot("settings-machines", look, store, MachinesScreen())
        }
    }

    private struct FilterRowHost: View {
        @State var filter: String
        @FocusState private var isTyping: Bool

        var body: some View {
            FilterRow(filter: $filter, isTyping: $isTyping) {}
        }
    }

    func testTheFilterRowKeepsItsHeightWithAndWithoutText() async throws {
        var tagged = oneMachine
        tagged.sessions[0].tags = ["lane"]
        let store = await store(tagged)
        for look in looks {
            var heights: Set<CGFloat> = []
            for text in ["", "log"] {
                heights.insert(try shoot(text.isEmpty ? "filter-row" : "filter-row-typed", look, store, fitted: true, FilterRowHost(filter: text)).height)
            }
            XCTAssertEqual(heights.count, 1, "\(look.name): the menu and Cancel take the same room \(heights)")
            XCTAssertGreaterThanOrEqual(heights.first ?? 0, 44, "a full target")
        }
    }

    func testTheTreeHeaderIsOneRowOf48PointsAndItsButtonsAreFullTargets() async throws {
        let store = await store()
        for look in looks {
            let header = PageHeader(title: "Sessions") {
                HeaderIcon(symbol: "sidebar.left")
            } trailing: {
                PageMark()
                HeaderIcon(symbol: "plus")
            }
            let height = try shoot("tree-header", look, store, fitted: true, header).height
            XCTAssertEqual(height, 48, accuracy: 0.5, "\(look.name): one row, also with large text")
        }
    }

    func testTheHeaderIsOneRowOfTheSameHeightInEveryState() async throws {
        let store = await store()
        let session = try XCTUnwrap(store.snapshot.sessions.first)
        for look in looks {
            var heights: Set<CGFloat> = []
            for (name, isOpen, asks) in [("closed", false, false), ("asks", false, true), ("open", true, true)] {
                let header = BranchHeader(
                    program: "terminal", title: "dev server", detail: session.name, spoken: "dev server", isOpen: .constant(isOpen), waiting: asks ? 1 : 0
                ) { Color.clear.frame(width: 48, height: 48) }
                heights.insert(try shoot("header-\(name)", look, store, fitted: true, header).height)
            }
            XCTAssertEqual(heights.count, 1, "\(look.name): \(heights)")
            XCTAssertEqual(heights.first ?? 0, 48, accuracy: 0.5, "one row of 48 pt, also with large text")
        }
    }

    private var asking: Snapshot {
        var asking = oneMachine
        asking.needsYou = [
            bannerQuestion("request:local/s-2:claude:r1", session: "local/s-2", title: "Kitchen Manager", question: "Run the migration on the staging database now?"),
            bannerQuestion("request:local/s-3:claude:r2", session: "local/s-3", title: "Spool holder", question: "Print the test part at 0.2 mm?"),
        ]
        return asking
    }

    func testTheBannerSitsUnderTheHeaderOfTheTreeASessionAndTheSidebar() async throws {
        let store = await store(asking)
        for look in looks where look.name != "narrow" {
            let sidebar = AppNavigation()
            sidebar.openSidebar()
            let screens: [(String, AppNavigation, AnyView)] = [
                ("tree", AppNavigation(), AnyView(NavigationStack { TrunkScreen() })),
                ("session", AppNavigation(), AnyView(NavigationStack { BranchScreen(ref: SessionRef(id: "local/s-4")) })),
                ("sidebar", sidebar, AnyView(SidebarHost { TrunkScreen() })),
            ]
            for (name, nav, screen) in screens {
                let center = BannerCenter()
                _ = try shoot("banner-\(name)", look, store, nav: nav, withBanner(screen, store: store, center: center))
                XCTAssertNotNil(center.policy.current, "\(name): a banner shows")
                XCTAssertGreaterThanOrEqual(center.edges.top, 48, "\(look.name) \(name): the banner starts under the 48 pt header")
            }
        }
    }

    func testTheOpenBranchDraws() async throws {
        let store = await store()
        let session = try XCTUnwrap(store.snapshot.sessions.first)
        let parts = sessionParts(session: session, needsYou: store.needsYou)
        XCTAssertEqual(parts.map(\.name), ["claude", "reviewer", "dev server"])
        for look in looks {
            _ = try shoot("branch", look, store, BranchPanel(session: session, parts: parts, shown: "terminal:t-dev server", machine: "studio", place: "acme/recipes", lifecycle: SessionLifecycle()) { _ in })
        }
    }
}
