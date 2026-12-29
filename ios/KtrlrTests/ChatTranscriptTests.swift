import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// The transcript in dark, light, another theme and at large text. The pictures are written only when CHAT_SNAPSHOTS names a folder
/// (pass it as TEST_RUNNER_CHAT_SNAPSHOTS), for a person to look at.
@MainActor
final class ChatTranscriptTests: XCTestCase {
    private func tool(_ name: String, _ kind: String, _ summary: String, code: Bool = false, badge: String = "", state: ToolState = .done, plan: String = "") -> ChatTool {
        ChatTool(
            name: name, kind: kind, summary: summary, summaryIsCode: code, badge: badge, state: state, input: "", output: "", hiddenOutputLines: 0, diffs: [], plan: plan, inBackground: false, subagents: 0, openSubagents: 0)
    }

    private func turn(_ id: String, _ role: ChatRole, _ text: String = "", tool: ChatTool? = nil, notSent: NotSent? = nil, streaming: Bool = false, nestedIn: String? = nil) -> ChatTurn {
        ChatTurn(id: id, role: role, text: text, streaming: streaming, tool: tool, notSent: notSent, atMs: nil, endedMs: nil, nestedIn: nestedIn, sender: nil)
    }

    private func view(_ rows: [ChatRow], status: ChatStatus = .idle, activity: String? = nil) -> ChatView {
        ChatView(
            rows: rows, earlier: 0, inChatView: true, agent: "claude", model: nil, modelLabel: "", modelValue: nil, models: [], efforts: [], effort: nil, modeLabel: "", modeRisky: false, mode: nil,
            modes: [], status: status, activity: activity, turnStartedMs: status == .idle ? nil : Int64(Date().timeIntervalSince1970 * 1000) - 42_000, error: nil, ask: nil, commands: [])
    }

    private var edit: ChatTurn { turn("e", .tool, tool: tool("Edit", "edit", "crates/search/src/alias.rs", badge: "+48 -6")) }
    private var shell: ChatTurn { turn("s", .tool, tool: tool("Shell", "shell", "cargo test -p pantry-search", code: true, state: .failed)) }

    private var working: ChatView {
        let run = ChatRun(id: "e", text: "Edited alias.rs \u{b7} ran 1 command \u{b7} 3m 5s", failed: 1, live: false, asks: false, turns: [edit, shell])
        let asks = ChatRun(
            id: "r", text: "Explored 1 file \u{b7} ran 1 command", failed: 0, live: true, asks: true,
            turns: [
                turn("r", .tool, tool: tool("Read", "read", "web/pantry/SearchRow.tsx", badge: "L1-80")),
                turn("m", .tool, tool: tool("notes: search", "", "scallion", state: .running)),
                turn("q", .tool, tool: tool("Shell", "shell", "rm -rf build", code: true, state: .asking)),
            ])
        return view(
            [
                .turn(turn: turn("u", .user, "Make pantry search find an ingredient by any of its aliases, so \"scallion\" finds green onion.")), .run(run: run),
                .turn(turn: turn("a", .assistant, "Alias lookups now go through one `alias_index`, built when the pantry loads.")),
                .turn(turn: turn("p", .tool, tool: tool("Plan", "", "", state: .asking, plan: "1. Return the matched alias with each hit.\n2. Draw it after the name."))), .run(run: asks),
            ], status: .working, activity: "Running cargo clippy")
    }

    private var notSent: ChatView {
        let hint = "The agent stopped reading messages, so Ktrlr ended it. A new message starts it again."
        return view([
            .turn(turn: turn("u", .user, "Add limits", notSent: NotSent(reason: "Ktrlr restarted before the agent read this message.", hint: nil))),
            .turn(turn: turn("v", .user, "Then run the pantry tests and tell me which ones are slow.", notSent: NotSent(reason: "The agent stopped reading messages.", hint: hint))),
        ], status: .stopped)
    }

    func testTheTranscriptDrawsInEveryLook() async throws {
        let hub = FakeHub()
        let store = hub.makeStore()
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: true))
        await flush()
        let tokyo = try XCTUnwrap(Theme.named("tokyo-night"))
        for (name, theme, type) in [("dark", Theme.hive, DynamicTypeSize.large), ("light", .hiveLight, .large), ("tokyo", tokyo, .large), ("large", .hive, .accessibility2)] {
            for (what, shown) in [("working", working), ("not-sent", notSent), ("empty", view([]))] {
                let chat = ChatStore()
                chat.adopt(FakeConversation(view: shown))
                let screen = ChatScreen(chat: chat, draft: .constant(""))
                    .environment(store).environment(\.theme, theme).dynamicTypeSize(type).tint(theme.color("accent"))
                _ = draw(screen, in: CGSize(width: 402, height: 780), fitted: false, style: theme.isLight ? .light : .dark, folder: "CHAT_SNAPSHOTS", name: "\(what)-\(name)")
            }
        }
    }

    /// The deepest nesting the core still formats, on the whole screen. Half of an iPhone's stack stays free for what is above it in the app.
    func testTheDeepestMessageLeavesRoomOnTheMainStack() async {
        let hub = FakeHub()
        let store = hub.makeStore()
        await flush()
        let shapes = [
            ("lists", (0..<12).map { String(repeating: "  ", count: $0) + "- item\n" }.joined()), ("quotes", String(repeating: "> ", count: 12) + "x"),
            ("lists in quotes", String(repeating: "> - ", count: 6) + "x"),
        ]
        let past = String(repeating: "> ", count: 13) + "x"
        XCTAssertEqual(parseMarkdown(text: past), [.plain(text: past)], "the core's limit moved: draw the new deepest nesting here")
        for (name, text) in shapes {
            if case .plain = parseMarkdown(text: text)[0] { XCTFail("\(name) no longer reach the core's limit with a format") }
            let chat = ChatStore()
            chat.adopt(FakeConversation(view: view([.turn(turn: turn("a", .assistant, text))])))
            let screen = ChatScreen(chat: chat, draft: .constant("")).environment(store).environment(\.theme, .hive)
            let used = mainStackUse { _ = draw(screen, in: CGSize(width: 402, height: 780), fitted: false, folder: "CHAT_SNAPSHOTS", name: "deepest-\(name)") }
            XCTAssertLessThan(used, 512 * 1024, name)
        }
    }

    func testARunIsOneLineUntilItOpens() {
        let run = ChatRun(id: "e", text: "Edited alias.rs \u{b7} ran 1 command", failed: 1, live: false, asks: false, turns: [edit, shell])
        func height(open: Bool) -> CGFloat {
            let row = ToolRunRow(run: run, open: open, outlivesTurn: false) {} calls: { Color.clear.frame(height: 88) }
            return draw(row.environment(\.theme, .hive), in: CGSize(width: 402, height: 800), folder: "CHAT_SNAPSHOTS", name: "run-\(open)").size.height
        }
        XCTAssertEqual(height(open: false), 44, accuracy: 0.5)
        XCTAssertEqual(height(open: true), 132, accuracy: 0.5)
    }

    func testARowKeepsItsHeightWhenItsCallEnds() {
        let heights = [ToolState.running, .done, .failed, .asking, .denied, .lost].map { state in
            let row = ToolCallRow(id: "s", tool: tool("Shell", "shell", "cargo test", code: true, state: state), expanded: false) {}
            return draw(row.environment(\.theme, .hive), in: CGSize(width: 402, height: 800), folder: "CHAT_SNAPSHOTS", name: "state-\(state)").size.height
        }
        XCTAssertEqual(Set(heights).count, 1, "\(heights)")
    }

    func testACallThatAToolMadeShowsUnderItOnceItOpens() {
        let read = tool("Read", "read", "a.rs")
        let run = ChatRun(
            id: "c", text: "", failed: 0, live: false, asks: false,
            turns: [
                turn("c", .tool, tool: tool("codemode", "", "")), turn("c/1", .tool, tool: tool("codemode", "", ""), nestedIn: "c"), turn("c/1/1", .tool, tool: read, nestedIn: "c/1"),
                turn("c/2", .tool, tool: tool("Subagent", "agent", ""), nestedIn: "c"), turn("d", .tool, tool: read, nestedIn: "gone"),
            ])
        func rows(_ open: Set<String>) -> [String] { run.shown(open.contains).map { "\($0.turn.id) \($0.depth)" } }
        XCTAssertEqual(rows([]), ["c 0", "c/2 0", "d 0"], "a call that started subagents always has a row")
        XCTAssertEqual(rows(["c"]), ["c 0", "c/1 1", "c/2 1", "d 0"])
        XCTAssertEqual(rows(["c", "c/1"]), ["c 0", "c/1 1", "c/1/1 2", "c/2 1", "d 0"])
        XCTAssertEqual(rows(["c/1"]), ["c 0", "c/2 0", "d 0"], "its caller is closed")
    }

    func testARunStaysOpenWhenItsFirstCallCloses() {
        var open = OpenRows()
        XCTAssertTrue(open.toggle("a", alone: true))
        XCTAssertTrue(open.contains(OpenRows.runKey("a")), "a row opened alone stays open when it becomes the first of a run")
        XCTAssertFalse(open.toggle("a", alone: false))
        XCTAssertTrue(open.contains(OpenRows.runKey("a")), "its run stays open when it closes there")
        XCTAssertFalse(open.toggle(OpenRows.runKey("a"), alone: false))
        XCTAssertTrue(open.toggle("a", alone: true))
        XCTAssertFalse(open.toggle("a", alone: true))
        XCTAssertFalse(open.contains(OpenRows.runKey("a")), "a row closed alone leaves nothing open")
    }

    /// The accessibility label keeps the words when the row does not draw them, so this reads the picture.
    func testAFinishedCallDrawsItsNameAndSummary() throws {
        func ink(_ summary: String, _ state: ToolState) throws -> Int {
            let row = ToolCallRow(id: "s", tool: tool("Shell", "shell", summary, code: true, state: state), expanded: false) {}
            let window = draw(row.environment(\.theme, .hive), in: CGSize(width: 402, height: 800), folder: "CHAT_SNAPSHOTS", name: "ink-\(state)").window
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in window.drawHierarchy(in: window.bounds, afterScreenUpdates: true) }
            // Between the chevron and the state mark.
            return try brightPixels(image, from: 18, to: 340)
        }
        let done = try ink("cargo test", .done)
        XCTAssertEqual(done, try ink("cargo test", .failed), "the words are the same with and without a mark")
        XCTAssertGreaterThan(done, try ink("", .done), "the summary shows")
        XCTAssertGreaterThan(try ink("", .done), 0, "the name shows")
    }

    private func brightPixels(_ image: UIImage, from: CGFloat, to: CGFloat) throws -> Int {
        let width = Int(image.size.width), height = Int(image.size.height)
        var gray = [UInt8](repeating: 0, count: width * height)
        let context = try XCTUnwrap(
            CGContext(data: &gray, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue))
        context.draw(try XCTUnwrap(image.cgImage), in: CGRect(x: 0, y: 0, width: width, height: height))
        return (0..<height).reduce(0) { sum, y in sum + (Int(from)..<min(Int(to), width)).filter { gray[y * width + $0] > 60 }.count }
    }

    func testTheLightRestsOutsideTheWordsAndItsCoverHidesThemThere() {
        for width in [0, 40, 300, 900] as [CGFloat] {
            let path = LightPath.ends(width: width), half = LightPath.coverWidth(width) / 2
            XCTAssertLessThanOrEqual(path.from + LightPath.band / 2, 0)
            XCTAssertGreaterThanOrEqual(path.to - LightPath.band / 2, width)
            XCTAssertGreaterThanOrEqual(path.from + half, width, "the cover reaches the end of the words at the start")
            XCTAssertLessThanOrEqual(path.to - half, 0, "and their start at the end")
        }
    }

    func testCoveredWordsReadInTheRestingTone() {
        let opacity = LightPath.coverOpacity(bright: .white, rest: UIColor(white: 0.6, alpha: 1), behind: UIColor(white: 0.1, alpha: 1))
        XCTAssertEqual(1 - opacity + 0.1 * opacity, 0.6, accuracy: 0.01)
        XCTAssertEqual(LightPath.coverOpacity(bright: .white, rest: .white, behind: .black), 0)
    }

    func testALongDiffShowsItsFirstLinesAcrossHunks() {
        let hunk = { (n: Int) in DiffHunk(header: "@@ \(n)", lines: (0..<6).map { DiffLine(kind: .added, text: "l\($0)") }) }
        let cut = DiffView.cut([hunk(1), hunk(2), hunk(3)], limit: 10)
        XCTAssertEqual(cut.shown.map(\.lines.count), [6, 4])
        XCTAssertEqual(cut.hidden, 8)
        let short = DiffView.cut([hunk(1)], limit: 10)
        XCTAssertEqual(short.shown.map(\.lines.count), [6])
        XCTAssertEqual(short.hidden, 0)
    }
}
