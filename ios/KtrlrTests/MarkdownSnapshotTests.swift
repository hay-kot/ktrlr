import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws a reply with every Markdown element on the dark theme at iPhone 17 Pro width. The pictures are written only when
/// MARKDOWN_SNAPSHOTS names a folder (pass it as TEST_RUNNER_MARKDOWN_SNAPSHOTS), for a person to look at; the checks are on the drawn size.
@MainActor
final class MarkdownSnapshotTests: XCTestCase {
    private let width: CGFloat = 402

    static let lists = """
        # Plan

        Here is **bold**, *italic*, ~~struck~~, `inline code` and a [link](https://example.com).

        ## Steps

        1. Add the schema
        2. Wire the model
           - nested bullet
           - another one
        3. Test it

        Starting at five:

        5. five
        6. six

        - [x] parse in the core
        - [ ] draw in SwiftUI

        """

    static let quoteAndTables = """
        > A quote with **bold** text.
        > > And a nested one.

        | Name | Qty | Note |
        |:-----|----:|:----:|
        | apples | 12 | fresh |
        | a much longer name that wraps because it runs past the cap of a cell | 3 | ok |

        | Column one | Column two | Column three | Column four | Column five |
        |---|---|---|---|---|
        | alpha | bravo | charlie | delta | echo |
        """

    static let codeAndRest = """
        ---

        ```swift
        let value = compute(input) // a long line that needs the sideways scroll to be read in full
        print(value)
        ```

        ![diagram](https://example.com/diagram.png)
        """

    private func draw(_ text: String, name: String) -> CGFloat {
        let view = MarkdownText(text: text)
            .foregroundStyle(Theme.hive.color("foreground"))
            .padding(16)
            .frame(width: width, alignment: .leading)
            .background(Theme.hive.color("background"))
            .environment(\.theme, .hive)
            .environment(\.colorScheme, .dark)
            .modifier(ChatTextScale())
        let host = UIHostingController(rootView: view)
        host.overrideUserInterfaceStyle = .dark
        host.safeAreaRegions = []
        let size = host.sizeThatFits(in: CGSize(width: width, height: 4000))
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
        if let folder = ProcessInfo.processInfo.environment["MARKDOWN_SNAPSHOTS"], let png = image.pngData() {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: folder).appendingPathComponent("markdown-\(name).png"))
        }
        XCTAssertLessThanOrEqual(size.width, width, "the transcript never grows sideways")
        return size.height
    }

    func testAReplyWithEveryElementDrawsWithinTheScreenWidth() {
        XCTAssertGreaterThan(draw(Self.lists, name: "lists"), 300)
        XCTAssertGreaterThan(draw(Self.quoteAndTables, name: "quote-tables"), 200)
        XCTAssertGreaterThan(draw(Self.codeAndRest, name: "code"), 100)
    }

    func testAnUnfinishedFenceAndAHalfTableDrawWithoutTrouble() {
        XCTAssertGreaterThan(draw("Look:\n\n| a | b |\n|---|---|\n| 1", name: "streaming-table"), 40)
        XCTAssertGreaterThan(draw("Look:\n```rust\nlet x = 1\nlet y", name: "streaming-fence"), 40)
    }
}
