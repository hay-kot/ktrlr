import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the question card on the dark theme at iPhone 17 Pro width. The pictures are written only when QUESTION_SNAPSHOTS names a
/// folder (pass it as TEST_RUNNER_QUESTION_SNAPSHOTS), for a person to look at; the checks are on the drawn size and the rules.
@MainActor
final class QuestionCardTests: XCTestCase {
    private let width: CGFloat = 402

    private func ask(multi: Bool = false, other: Bool = true) -> NeedsYouItem {
        let options = ["Yes, it shows (Recommended)", "Shows, but looks off", "Does not show"].enumerated().map { index, label in
            NeedsYouOption(label: label, detail: index == 0 ? "The card arrived and answering works" : index == 1 ? "It arrived but something about it needs fixing" : nil,
                answer: multi ? nil : .ask(id: "local/ask-1", options: [label], note: nil))
        }
        return NeedsYouItem(id: "ask:local/ask-1", source: .ask, machine: "local", session: "local/s-1", title: "Ktrlr Manager", repo: "hay-kot/ktrlr", terminal: nil, agent: nil,
            question: "Test from the orchestrator: did this question card reach your phone?", options: options, header: "Test", multi: multi, other: other, atMs: 1_797_100_651_780)
    }

    private func card(_ item: NeedsYouItem, open: Bool = true, draft: AnswerDraft? = nil) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            QuestionHeader(title: item.title, tag: item.header, place: item.repo, atMs: item.atMs)
            Text(item.question).font(.body).foregroundStyle(Theme.hive.color("foreground"))
            QuestionOptions(choices: item.choices, multi: item.multi, other: item.other, draft: draft, idStem: "q", pick: { _ in }, submit: { _, _ in })
            if open {
                Label("Open session", systemImage: "arrow.up.right.square").font(.subheadline).foregroundStyle(Theme.hive.color("muted")).frame(minHeight: 44)
            }
        }
        .padding(16)
        .frame(width: width, alignment: .leading)
        .background(Theme.hive.color("raised"))
        .environment(\.theme, .hive)
        .environment(\.colorScheme, .dark)
    }

    private func draw<V: View>(_ view: V, name: String) -> CGFloat {
        KtrlrTests.draw(view, in: CGSize(width: width, height: 1200), folder: "QUESTION_SNAPSHOTS", name: "question-\(name)").size.height
    }

    private func picture<V: View>(_ view: V, name: String) -> Data? {
        let window = KtrlrTests.draw(view, in: CGSize(width: width, height: 1200), folder: "QUESTION_SNAPSHOTS", name: "question-\(name)").window
        return UIGraphicsImageRenderer(bounds: window.bounds).image { _ in window.drawHierarchy(in: window.bounds, afterScreenUpdates: true) }.pngData()
    }

    func testARecommendedAnswerIsMarkedInWordsAndGoesBackAsItCame() {
        let choice = QuestionChoice(label: "Monthly (Recommended)", detail: nil)
        XCTAssertTrue(choice.isRecommended)
        XCTAssertEqual(choice.words, "Monthly")
        XCTAssertEqual(choice.label, "Monthly (Recommended)")
        XCTAssertFalse(QuestionChoice(label: "Yearly", detail: nil).isRecommended)
    }

    func testTheCardsDrawAndAMultiCardIsTallerThanASingleOne() {
        let single = draw(card(ask()), name: "single")
        let multi = draw(card(ask(multi: true)), name: "multi")
        _ = draw(card(ask(other: false)), name: "no-other")
        XCTAssertGreaterThan(multi, single, "the Submit button adds a row")
        XCTAssertGreaterThan(single, 200)
    }

    func testAnAnswerThatFailedIsBackInTheCard() {
        let empty = draw(card(ask()), name: "empty")
        XCTAssertGreaterThan(draw(card(ask(), draft: AnswerDraft(picks: [], text: "Neither")), name: "draft-text"), empty, "the field for words is open")

        let checks = ask(multi: true)
        var checkedInTheTerminal = checks
        for index in [0, 2] { checkedInTheTerminal.options[index].picked = true }
        let restored = picture(card(checks, draft: AnswerDraft(picks: [0, 2], text: nil)), name: "draft-checks")
        XCTAssertEqual(restored, picture(card(checkedInTheTerminal), name: "terminal-checks"))
        XCTAssertNotEqual(restored, picture(card(checks), name: "no-checks"))
    }

    func testAnAskOfSeveralQuestionsHasNoChoiceToTap() {
        var item = ask(multi: true)
        item.multi = false
        XCTAssertFalse(item.choices.contains(where: \.enabled))
    }

    func testAChoiceOfAnAskIsEnabledEvenWithoutAOneTapAnswer() {
        XCTAssertTrue(ask(multi: true).choices.allSatisfy(\.enabled))
        var menu = ask()
        menu.source = .terminalQuestion
        menu.options[0].answer = nil
        XCTAssertEqual(menu.choices.map(\.enabled), [false, true, true])
    }

    func testLimitedKeepsTheNamedOptionsInOrder() {
        XCTAssertEqual(ask().limited(to: [2, 0]).options.map(\.label), ["Does not show", "Yes, it shows (Recommended)"])
    }
}
