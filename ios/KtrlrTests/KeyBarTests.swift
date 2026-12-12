import KtrlrCore
import UIKit
import XCTest

@testable import Ktrlr

@MainActor
final class KeyBarTests: XCTestCase {
    private func key(_ code: TermKeyCode, ctrl: Bool = false, alt: Bool = false, shift: Bool = false) -> TermKey {
        TermKey(key: code, ctrl: ctrl, alt: alt, shift: shift)
    }

    private func buttons(in view: UIView) -> [UIButton] {
        (view as? UIButton).map { [$0] } ?? [] + view.subviews.flatMap(buttons(in:))
    }

    private func button(_ id: String, in bar: UIView) throws -> UIButton {
        try XCTUnwrap(buttons(in: bar).first { $0.accessibilityIdentifier == id }, id)
    }

    private func bar(_ sent: @escaping (TermKey) -> Void = { _ in }) -> KeyAccessoryBar {
        let bar = KeyAccessoryBar(send: sent)
        bar.frame = CGRect(x: 0, y: 0, width: 390, height: 56)
        bar.layoutIfNeeded()
        return bar
    }

    func testEveryPageFitsAFingerAndKeepsTheKeysTheRowAlwaysHad() {
        for page in KeyBarLayout.pages { XCTAssertLessThanOrEqual(page.count, 5) }
        let ids = KeyBarLayout.pages.flatMap { $0 }.compactMap { item -> String? in
            if case .key(let id, _, _, _) = item { return id }
            return nil
        }
        for id in ["esc", "tab", "shift-tab", "\u{2190}", "\u{2191}", "\u{2193}", "\u{2192}", "1", "2", "3", "|", "~", "/", "-", "\\", "pgup", "pgdn", "home", "end"] {
            XCTAssertTrue(ids.contains(id), id)
        }
        XCTAssertEqual(ids.count, Set(ids).count)
    }

    func testEveryKeyLabelFitsOneLineInTheWidthOfAKeyOnANarrowPhone() throws {
        let narrowKey: CGFloat = 36
        let titles = KeyBarLayout.pages.flatMap { $0 }.compactMap { item -> String? in
            if case .key(_, let title, _, _) = item { return title }
            return nil
        } + ["ctrl", "alt"]
        for title in titles {
            let font = KeyBar.titleFont(title, fitting: narrowKey)
            XCTAssertLessThanOrEqual((title as NSString).size(withAttributes: [.font: font]).width, narrowKey, title)
            XCTAssertGreaterThanOrEqual(font.pointSize, KeyBar.smallestKeyFontSize, title)
        }
        XCTAssertEqual(KeyBar.titleFont("tab", fitting: 0).pointSize, KeyBar.keyFontSize, "before layout a key keeps its normal size")
        XCTAssertLessThan(KeyBar.titleFont("\u{21E7}tab", fitting: narrowKey).pointSize, KeyBar.keyFontSize)
    }

    func testKeysSendTheirKey() throws {
        var sent: [TermKey] = []
        let bar = bar { sent.append($0) }
        for (id, expected) in [
            ("key-esc", key(.escape)),
            ("key-tab", key(.tab)),
            ("key-shift-tab", key(.tab, shift: true)),
            ("key-\u{2191}", key(.up)),
            ("key-pgdn", key(.pageDown)),
            ("key-|", key(.character(text: "|"))),
            ("key-enter", key(.enter)),
        ] {
            sent = []
            try button(id, in: bar).sendActions(for: .touchUpInside)
            XCTAssertEqual(sent, [expected], id)
        }
    }

    func testCtrlAndAltStayArmedUntilTakenOnce() throws {
        let bar = bar()
        try button("key-ctrl", in: bar).sendActions(for: .touchUpInside)
        try button("key-alt", in: bar).sendActions(for: .touchUpInside)
        XCTAssertTrue(bar.ctrlArmed)
        XCTAssertTrue(bar.altArmed)
        XCTAssertEqual(try button("key-ctrl", in: bar).accessibilityValue, "on")
        let taken = bar.takeModifiers()
        XCTAssertTrue(taken.ctrl)
        XCTAssertTrue(taken.alt)
        let again = bar.takeModifiers()
        XCTAssertFalse(again.ctrl)
        XCTAssertFalse(again.alt)
        XCTAssertEqual(try button("key-ctrl", in: bar).accessibilityValue, "off")
    }

    func testTappingAnArmedModifierDisarmsIt() throws {
        let bar = bar()
        let ctrl = try button("key-ctrl", in: bar)
        ctrl.sendActions(for: .touchUpInside)
        ctrl.sendActions(for: .touchUpInside)
        XCTAssertFalse(bar.ctrlArmed)
    }

    func testKeyboardAndComposeButtonsCallTheirHandlers() throws {
        let bar = bar()
        var toggled = 0
        var composed = 0
        bar.onToggleKeyboard = { toggled += 1 }
        bar.onCompose = { composed += 1 }
        try button("key-keyboard", in: bar).sendActions(for: .touchUpInside)
        try button("key-compose", in: bar).sendActions(for: .touchUpInside)
        XCTAssertEqual(toggled, 1)
        XCTAssertEqual(composed, 1)
    }

    func testKeyboardButtonSaysWhatItWillDo() throws {
        let bar = bar()
        XCTAssertEqual(try button("key-keyboard", in: bar).accessibilityLabel, "Show keyboard")
        bar.setKeyboardShown(true)
        XCTAssertEqual(try button("key-keyboard", in: bar).accessibilityLabel, "Hide keyboard")
    }

    func testBarAppliesThemeTokensToItsPills() {
        let bar = bar()
        bar.apply(theme: .hive)
        XCTAssertEqual(bar.subviews.flatMap(\.subviews).first?.backgroundColor, UIColor(Theme.hive.color("raised")))
    }
}

private final class RecordingSink: TerminalSink {
    var calls: [ComposeSend.Step] = []
    func text(text: String) { calls.append(.text(text)) }
    func paste(text: String) { calls.append(.paste(text)) }
    func key(key: TermKey) { calls.append(.key(key)) }
}

@MainActor
final class ComposeSendTests: XCTestCase {
    private let enter = TermKey(key: .enter, ctrl: false, alt: false, shift: false)

    func testALineIsTypedThenEnterIsPressed() {
        XCTAssertEqual(ComposeSend.steps(for: "ls -la", enter: true), [.text("ls -la"), .key(enter)])
    }

    func testWithoutEnterOnlyTheTextGoes() {
        XCTAssertEqual(ComposeSend.steps(for: "git st", enter: false), [.text("git st")])
    }

    func testSeveralLinesArePastedSoNoneRunsEarly() {
        XCTAssertEqual(ComposeSend.steps(for: "a\r\nb\nc", enter: true), [.paste("a\nb\nc"), .key(enter)])
    }

    func testTrailingNewlinesAreDroppedBecauseEnterIsItsOwnKey() {
        XCTAssertEqual(ComposeSend.steps(for: "echo hi\n\n", enter: true), [.text("echo hi"), .key(enter)])
    }

    func testNothingTypedSendsNothing() {
        XCTAssertEqual(ComposeSend.steps(for: "", enter: true), [])
        XCTAssertEqual(ComposeSend.steps(for: "\n\n", enter: true), [])
    }

    func testSendRunsTheStepsInOrderOnTheTerminal() {
        let sink = RecordingSink()
        ComposeSend.run(ComposeSend.steps(for: "x\ny", enter: true), on: sink)
        XCTAssertEqual(sink.calls, [.paste("x\ny"), .key(enter)])
    }
}
