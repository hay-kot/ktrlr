import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws collapsed tool rows on an iPhone 17 Pro width. The pictures are written only when TOOL_SNAPSHOTS names a folder (pass it
/// as TEST_RUNNER_TOOL_SNAPSHOTS), for a person to look at.
@MainActor
final class ToolCallRowSnapshotTests: XCTestCase {
    private func tool(_ name: String, kind: String, summary: String, badge: String = "") -> ChatTool {
        ChatTool(name: name, kind: kind, summary: summary, summaryIsCode: kind == "shell", badge: badge, state: .done, input: "", output: "", hiddenOutputLines: 0, diffs: [], plan: "",
            inBackground: false, subagents: 0, openSubagents: 0)
    }

    func testLongSummariesStayOnOneLine() {
        let rows = [
            tool("Shell", kind: "shell", summary: "cd \"~/Library/Mobile Documents/Models/Spice Rack/rack-v3.3mf\" && echo ok"),
            tool("Read", kind: "read", summary: "~/code/pantry/crates/pantry-search/src/index/tokenizer.rs", badge: "L1-80"),
            tool("Edit", kind: "edit", summary: "~/code/pantry/crates/pantry-search/src/index/tokenizer.rs", badge: "+12 -3"),
            tool("Grep", kind: "grep", summary: "fn tokenize in ~/code/pantry/crates/pantry-search/src"),
        ]
        let view = VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                ToolCallRow(id: "t\(index)", tool: row, expanded: false) {}
            }
        }
        .padding(.horizontal, 12)
        .frame(width: 402)
        .background(Theme.hive.color("background"))
        .environment(\.theme, .hive)
        let size = draw(view, in: CGSize(width: 402, height: 800), folder: "TOOL_SNAPSHOTS", name: "tool-rows").size
        XCTAssertLessThanOrEqual(size.height, CGFloat(rows.count) * 60, "each row is one line")
    }
}
