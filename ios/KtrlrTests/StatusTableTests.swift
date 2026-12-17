import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

final class StatusTableTests: XCTestCase {
    func testAnErrorShowsAsNeedingYou() {
        XCTAssertEqual(StatusTable.agentEntry("error")?.word, "blocked")
        XCTAssertEqual(StatusTable.agentEntry("blocked")?.label, "Needs you")
        XCTAssertNil(StatusTable.agentEntry(nil))
        XCTAssertNil(StatusTable.agentEntry("sleeping"))
    }

    func testEveryLinkStateWordShowsAsConnectedConnectingOrOffline() {
        XCTAssertEqual(StatusTable.linkEntry("connected").label, "Connected")
        XCTAssertEqual(StatusTable.linkEntry("connecting").label, "Connecting")
        for word in ["offline", "host_key", "not_installed", "incompatible", "something_new"] {
            XCTAssertEqual(StatusTable.linkEntry(word).label, "Offline", word)
            XCTAssertEqual(StatusTable.linkEntry(word).token, "danger", word)
        }
    }

    func testHexTokensBecomeColours() {
        XCTAssertEqual(Theme.hive.tokens["background"], "#111318")
        let color = UIColor(Color(hex: "#ff8000"))
        var (red, green, blue, alpha) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
        color.getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        XCTAssertEqual(red, 1, accuracy: 0.01)
        XCTAssertEqual(green, 0.5, accuracy: 0.01)
        XCTAssertEqual(blue, 0, accuracy: 0.01)
        XCTAssertEqual(alpha, 1, accuracy: 0.01)
    }

    func testTheRustNeedsYouGroupingReachesSwift() {
        let item = { (id: String, machine: String, at: Int64) in
            NeedsYouItem(id: id, source: .ask, machine: machine, session: nil, title: id, repo: "", terminal: nil, agent: nil, question: "?", options: [], header: nil, multi: false, other: false, atMs: at)
        }
        let groups = groupNeedsYou(items: [item("a", "box", 1), item("b", "local", 1), item("c", "box", 2)])
        XCTAssertEqual(groups.map(\.machine), ["local", "box"], "the hub first")
        XCTAssertEqual(groups[1].items.map(\.id), ["c", "a"], "newest first")
    }
}
