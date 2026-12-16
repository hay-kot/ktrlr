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
        let options = ["Yes, it shows", "Shows, but looks off", "Does not show"].enumerated().map { index, label in
            NeedsYouOption(label: label, detail: index == 0 ? "The card arrived and answering works" : index == 1 ? "It arrived but something about it needs fixing" : nil,
                answer: multi ? nil : .ask(id: "local/ask-1", options: [label]))
        }
        return NeedsYouItem(id: "ask:local/ask-1", source: .ask, machine: "local", session: "local/s-1", title: "Ktrlr Manager", repo: "hay-kot/ktrlr", terminal: nil, agent: nil,
            question: "Test from the orchestrator: did this question card reach your phone?", options: options, header: "Test", multi: multi, other: other, atMs: 1_797_100_651_780)
    }

    private func card(_ item: NeedsYouItem, open: Bool = true) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            QuestionHeader(title: item.title, tag: item.header, place: item.repo, atMs: item.atMs)
            Text(item.question).font(.body).foregroundStyle(Theme.hive.color("foreground"))
            QuestionOptions(choices: item.choices, multi: item.multi, other: item.other, idStem: "q", pick: { _ in }, submit: { _, _ in })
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
        let host = UIHostingController(rootView: view)
        host.overrideUserInterfaceStyle = .dark
        host.safeAreaRegions = []
        let size = host.sizeThatFits(in: CGSize(width: width, height: 1200))
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        let window = scene.map { UIWindow(windowScene: $0) } ?? UIWindow()
        window.frame = CGRect(origin: .zero, size: size)
        window.rootViewController = host
        window.makeKeyAndVisible()
        host.view.frame = window.bounds
        host.view.layoutIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let folder = ProcessInfo.processInfo.environment["QUESTION_SNAPSHOTS"], let png = image.pngData() {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: folder).appendingPathComponent("question-\(name).png"))
        }
        return size.height
    }

    func testTheCardsDrawAndAMultiCardIsTallerThanASingleOne() {
        let single = draw(card(ask()), name: "single")
        let multi = draw(card(ask(multi: true)), name: "multi")
        _ = draw(card(ask(other: false)), name: "no-other")
        XCTAssertGreaterThan(multi, single, "the Submit button adds a row")
        XCTAssertGreaterThan(single, 200)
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
        XCTAssertEqual(ask().limited(to: [2, 0]).options.map(\.label), ["Does not show", "Yes, it shows"])
    }
}
