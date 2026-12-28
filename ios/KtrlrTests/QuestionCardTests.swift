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

    private let stores = Ask(
        id: "local/ask-2", machine: "local", session: "local/s-9", sessionName: "old-photos", agent: "claude", terminal: nil, body: "The table has **2 million** rows.",
        links: [AskLink(url: "https://example.com/plan", words: "The plan"), AskLink(url: nil, words: "/srv/plan.md")],
        questions: [
            AskQuestion(id: "q1", header: nil, question: "Which store?", options: [AskOption(label: "Table", description: nil, recommended: true), AskOption(label: "JSON (Recommended)", description: nil, recommended: false)], multi: false, other: true),
            AskQuestion(id: "q2", header: nil, question: "Which checks?", options: [AskOption(label: "Unit", description: nil, recommended: false), AskOption(label: "Box", description: nil, recommended: false)], multi: true, other: false),
        ], atMs: 1, end: nil)

    private func askCard(_ ask: Ask, _ draft: AskDraft = AskDraft()) -> some View {
        askCard(ask, .constant(draft))
    }

    private func askCard(_ ask: Ask, _ draft: Binding<AskDraft>) -> some View {
        AskQuestions(ask: ask, draft: draft, enabled: true, idStem: "q") { _ in }
            .padding(16)
            .frame(width: width, alignment: .leading)
            .background(Theme.hive.color("raised"))
            .environment(\.theme, .hive)
            .environment(\.colorScheme, .dark)
    }

    func testOnlyTheFlagOfAnAskRecommendsAndItsLabelStaysWhole() {
        let flagged = QuestionChoice(label: "Table", detail: nil, flag: true)
        XCTAssertTrue(flagged.isRecommended)
        let marked = QuestionChoice(label: "JSON (Recommended)", detail: nil, flag: false)
        XCTAssertFalse(marked.isRecommended)
        XCTAssertEqual(marked.words, "JSON (Recommended)")
    }

    func testAnAskGoesAsOneAnswerWithTheNoteOnlyWhileItsFieldIsOpen() {
        var draft = AskDraft()
        draft.note = "Keep a copy"
        XCTAssertNil(draft.answer(to: stores), "a note is no answer")
        draft.given = ["q1": AnswerDraft(picks: [0], text: nil), "q2": AnswerDraft(picks: [0, 1], text: nil)]
        let answers = [AskAnswerTo(id: "q1", answer: ["Table"]), AskAnswerTo(id: "q2", answer: ["Unit", "Box"])]
        XCTAssertEqual(draft.answer(to: stores), .askEach(id: "local/ask-2", answers: answers, note: nil))
        draft.beside = .note
        XCTAssertEqual(draft.answer(to: stores), .askEach(id: "local/ask-2", answers: answers, note: "Keep a copy"))
        draft.given["q1"] = nil
        XCTAssertEqual(draft.answer(to: stores), .askEach(id: "local/ask-2", answers: [answers[1]], note: "Keep a copy"), "a skipped question has no answer")
    }

    func testASkippedQuestionGoesOnAndAnAskWithNoAnswerCannotBeSentBySkipping() {
        let (first, last) = (stores.questions[0], stores.questions[1])
        let table = AnswerDraft(picks: [0], text: nil)
        var draft = AskDraft()
        XCTAssertTrue(draft.canSkip(first, of: stores))
        XCTAssertNil(draft.take(nil, for: first, of: stores))
        XCTAssertEqual(draft.step, 1)
        XCTAssertFalse(draft.canSkip(last, of: stores), "nothing is answered")
        XCTAssertNil(draft.take(nil, for: last, of: stores))
        XCTAssertEqual(draft.take(table, for: last, of: stores), .askEach(id: "local/ask-2", answers: [AskAnswerTo(id: "q2", answer: ["Unit"])], note: nil))
        XCTAssertFalse(draft.canSkip(last, of: stores), "its own answer goes with it")

        draft = AskDraft()
        XCTAssertNil(draft.take(table, for: first, of: stores), "the first answer waits for the last question")
        XCTAssertTrue(draft.canSkip(last, of: stores))
        XCTAssertEqual(draft.take(nil, for: last, of: stores), .askEach(id: "local/ask-2", answers: [AskAnswerTo(id: "q1", answer: ["Table"])], note: nil))
    }

    @Observable
    final class SharedDraft {
        var draft = AskDraft(step: 1, given: ["q1": AnswerDraft(picks: [0], text: nil)])
    }

    func testAPickOnOneScreenOfAnAskShowsOnTheOther() {
        let shared = SharedDraft()
        let live = KtrlrTests.draw(askCard(stores, Binding { shared.draft } set: { shared.draft = $0 }), in: CGSize(width: width, height: 1200), folder: "QUESTION_SNAPSHOTS", name: "question-shared").window
        func now() -> Data? { UIGraphicsImageRenderer(bounds: live.bounds).image { _ in live.drawHierarchy(in: live.bounds, afterScreenUpdates: true) }.pngData() }
        for picks: [UInt32] in [[0, 1], [1], []] {
            shared.draft.given["q2"] = picks.isEmpty ? nil : AnswerDraft(picks: picks, text: nil)
            let expected = picture(askCard(stores, shared.draft), name: "shared-\(picks.count)")
            let deadline = Date().addingTimeInterval(10)
            while now() != expected, Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
            XCTAssertEqual(now(), expected, "\(picks)")
        }
    }

    func testAnAskDrawsItsStepsItsWordsAndItsEnd() {
        let first = draw(askCard(stores), name: "ask-first")
        XCTAssertGreaterThan(draw(askCard(stores, AskDraft(beside: .note, note: "Keep a copy")), name: "ask-note"), first, "the note has a field")
        XCTAssertGreaterThan(draw(askCard(stores, AskDraft(beside: .reply, reply: "Ask me tomorrow")), name: "ask-reply"), first, "the reply has a field and a button")
        let second = AskDraft(step: 1, given: ["q1": AnswerDraft(picks: [0], text: nil)])
        XCTAssertNotEqual(picture(askCard(stores, second), name: "ask-second"), picture(askCard(stores), name: "ask-first-again"))
        let end = AskEnd(questions: [AskAnswered(question: "Which store?", answer: "Table")], words: "Note: Keep a copy", line: "Answered by sam on phone", atMs: 1_797_100_651_780)
        XCTAssertLessThan(draw(AskEnded(end: end).environment(\.theme, .hive).frame(width: width), name: "ask-ended"), first)
    }

    func testLimitedKeepsTheNamedOptionsInOrder() {
        XCTAssertEqual(ask().limited(to: [2, 0]).options.map(\.label), ["Does not show", "Yes, it shows (Recommended)"])
    }
}
