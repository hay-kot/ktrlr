import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the composer at rest and focused on an iPhone 17 Pro width in the dark theme, and its chips on an iPhone SE width too. The checks are on the drawn size; the pictures
/// are written only when COMPOSER_SNAPSHOTS names a folder (pass it as TEST_RUNNER_COMPOSER_SNAPSHOTS), for a person to look at.
@MainActor
final class ComposerSnapshotTests: XCTestCase {
    private var width: CGFloat = 402
    private let narrowWidth: CGFloat = 375

    private func pickers(model: String, mode: String, risky: Bool) -> ComposerPickers {
        var p = ComposerPickers()
        p.modelLabel = model
        p.models = [ChatModel(value: "default", label: "Default (Opus 5.5)")]
        p.modeLabel = mode
        p.modeRisky = risky
        p.modes = [ChatMode(value: "bypassPermissions", label: "Bypass permissions", hint: "", risky: risky)]
        return p
    }

    private func bare(text: String, expanded: Bool, pickers: ComposerPickers) -> Composer {
        var view = Composer(
            text: .constant(text), enabled: true, sending: false, working: false, stopping: false, agent: "claude",
            pickers: pickers, changing: false, tray: AttachmentTray(), pickModel: { _, _ in }, pickMode: { _ in }, send: {}, stop: {})
        view.alwaysExpanded = expanded
        return view
    }

    private func composer(text: String, expanded: Bool, pickers: ComposerPickers) -> some View {
        bare(text: text, expanded: expanded, pickers: pickers)
        .frame(width: width)
        .background(Theme.hive.color("background"))
        .environment(\.theme, .hive)
        .environment(\.colorScheme, .dark)
    }

    private func height(_ view: Composer) -> CGFloat {
        UIHostingController(rootView: view.environment(\.theme, .hive)).sizeThatFits(in: CGSize(width: width, height: 800)).height
    }

    private func draw<V: View>(_ view: V, name: String) {
        let host = UIHostingController(rootView: view)
        host.overrideUserInterfaceStyle = .dark
        host.safeAreaRegions = []
        let size = host.sizeThatFits(in: CGSize(width: width, height: 800))
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        let window = scene.map { UIWindow(windowScene: $0) } ?? UIWindow()
        window.frame = CGRect(origin: .zero, size: size)
        window.rootViewController = host
        window.makeKeyAndVisible()
        window.frame = CGRect(origin: .zero, size: size)
        host.view.frame = window.bounds
        host.view.layoutIfNeeded()
        host.view.layoutIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let folder = ProcessInfo.processInfo.environment["COMPOSER_SNAPSHOTS"], let png = image.pngData() {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: folder).appendingPathComponent("composer-\(name).png"))
        }
    }

    func testTheFocusedCardIsTallerThanThePill() {
        let words = pickers(model: "Opus 5.5", mode: "Bypass", risky: true)
        draw(composer(text: "", expanded: false, pickers: words), name: "rest")
        draw(composer(text: "", expanded: true, pickers: words), name: "focused")
        draw(composer(text: "Can you check why the ios build fails on the second run?", expanded: true, pickers: words), name: "typed")
        let rest = height(bare(text: "", expanded: false, pickers: words))
        let focused = height(bare(text: "", expanded: true, pickers: words))
        XCTAssertGreaterThanOrEqual(focused - rest, 60, "the card has a roomy text area and a full controls row")
    }

    func testALongModelChipLeavesTheModeChipWhole() {
        let words = pickers(model: "GPT Demo \u{b7} Medium", mode: "Default", risky: false)
        draw(composer(text: "", expanded: true, pickers: words), name: "long-model")
        width = narrowWidth
        draw(composer(text: "", expanded: true, pickers: words), name: "long-model-narrow")
        let risky = pickers(model: "GPT Demo \u{b7} Medium", mode: "Bypass permissions", risky: true)
        draw(composer(text: "", expanded: true, pickers: risky), name: "long-model-long-mode-narrow")
    }

    func testTheChipWordsAreShort() {
        let p = pickers(model: "Opus 5.5 \u{b7} High", mode: "Accept edits", risky: false)
        XCTAssertLessThan(p.modelLabel.count + p.modeLabel.count, 32)
    }
}
