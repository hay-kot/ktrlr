import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// The name line over the person's messages in a shared conversation. The pictures are written only when SENDER_SNAPSHOTS names a
/// folder (pass it as TEST_RUNNER_SENDER_SNAPSHOTS), for a person to look at.
@MainActor
final class UserMessageTests: XCTestCase {
    private func message(_ id: String, _ text: String, _ sender: ChatSender? = nil) -> ChatTurn {
        ChatTurn(id: id, role: .user, text: text, streaming: false, tool: nil, notSent: nil, atMs: nil, endedMs: nil, nestedIn: nil, sender: sender)
    }

    private func you(starts: Bool = true) -> ChatSender { ChatSender(name: "You", initials: "Y", series: nil, starts: starts) }

    private func guest(_ name: String, _ initials: String, _ series: UInt8?, starts: Bool = true) -> ChatSender {
        ChatSender(name: name, initials: initials, series: series, starts: starts)
    }

    @discardableResult
    private func picture(_ turns: [ChatTurn], theme: Theme, name: String) -> CGSize {
        let view = VStack(alignment: .trailing, spacing: 12) {
            ForEach(turns, id: \.id) { UserMessage(turn: $0) }
        }
        .padding(12)
        .frame(width: 402)
        .background(theme.color("background"))
        .environment(\.theme, theme)
        return draw(view, in: CGSize(width: 402, height: 1200), style: theme.isLight ? .light : .dark, folder: "SENDER_SNAPSHOTS", name: name).size
    }

    private var shared: [ChatTurn] {
        [
            message("u1", "Can you look at why the import drops the photos?", you()),
            message("g1", "It happens on the second page too.", guest("Alex Kim", "AK", 1)),
            message("g2", "Only for links with a query string.", guest("Alex Kim", "AK", 1, starts: false)),
            message("g3", "I can reproduce it with the bread recipe.", guest("Sam Ortiz", "SO", 2)),
            message("u2", "Thanks, both. Start with the query string.", you()),
        ]
    }

    func testSharedConversationNamesEachPersonInLightAndDark() {
        let lines = picture(shared, theme: .hive, name: "shared-dark")
        picture(shared, theme: .hiveLight, name: "shared-light")
        let unshared = picture(shared.map { message($0.id, $0.text) }, theme: .hive, name: "unshared-dark")
        XCTAssertGreaterThan(lines.height, unshared.height, "the name lines take room only while the chat is shared")
    }

    func testUnsharedConversationLooksAsBefore() {
        picture([message("u1", "Add a retry to the fetch."), message("u2", "And log the status.")], theme: .hiveLight, name: "unshared-light")
    }

    func testLongNameStaysOnOneLine() {
        // The daemon and the core cut a name at 40 characters; 40 wide letters are still far wider than the line.
        let long = guest(String(repeating: "W", count: 40), "W", 3)
        let one = picture([message("g1", "Short.", long)], theme: .hive, name: "long-name-dark")
        let short = picture([message("g1", "Short.", guest("Al", "A", 3))], theme: .hive, name: "short-name-dark")
        XCTAssertEqual(one.height, short.height, "a long name is cut, never wrapped")
    }

    func testVoiceOverReadsTheSenderWithTheWords() {
        XCTAssertEqual(senderSaid(guest("Alex Kim", "AK", 1), "try the cache"), "Alex Kim: try the cache")
        XCTAssertEqual(senderSaid(you(), "hi"), "You: hi")
    }

    func testInkOnAGuestsColourIsTheDesktopsChoice() {
        for theme in [Theme.hive, Theme.hiveLight] {
            for series in 1...8 {
                let token = "chart_\(series)"
                XCTAssertNotNil(theme.tokens[token], "\(theme.name) has \(token)")
            }
        }
        let dark = Theme(ThemeDefinition(name: "t", isLight: false, tokens: ["fill": "#f2a600", "deep": "#1a2b8c"]))
        XCTAssertEqual(dark.ink(on: "fill"), Color(hex: "#121212"), "dark ink on a light fill")
        XCTAssertEqual(dark.ink(on: "deep"), .white, "white ink on a deep fill")
    }
}
