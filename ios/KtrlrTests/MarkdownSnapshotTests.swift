import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws a reply with every Markdown element, mostly on the dark theme, at iPhone 17 Pro width. The pictures are written only when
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

    static let nested = """
        1. First step, with a line that is long enough to wrap onto a second one at this width
           - a bullet in it
             - and a third level, also long enough to wrap onto a second line here
           - another bullet

           A second paragraph of the first step.
        2. Code in a step:

           ```sh
           make build
           make test
           ```
        3. > A quote in a step
           > - with a bullet

        > Quoted words that go on for long enough to wrap onto a second line.
        >
        > 1. quoted step
        >    - and its bullet
        >
        > > A quote in a quote
        >
        > ```
        > quoted code
        > ```

        - [x] done
          - [ ] not done yet
        - ## A heading in a list

        - A table in a list:

          | Name | Qty |
          |:-----|----:|
          | apples | 12 |
        """

    private func draw(_ text: String, name: String, theme: Theme = .hive) -> CGFloat {
        let view = MarkdownText(text: text)
            .foregroundStyle(theme.color("foreground"))
            .padding(16)
            .frame(width: width, alignment: .leading)
            .background(theme.color("background"))
            .environment(\.theme, theme)
            .environment(\.colorScheme, theme.isLight ? .light : .dark)
            .modifier(ChatTextScale())
        let size = KtrlrTests.draw(view, in: CGSize(width: width, height: 4000), style: theme.isLight ? .light : .dark, folder: "MARKDOWN_SNAPSHOTS", name: "markdown-\(name)").size
        XCTAssertLessThanOrEqual(size.width, width, "the transcript never grows sideways")
        return size.height
    }

    func testAReplyWithEveryElementDrawsWithinTheScreenWidth() {
        XCTAssertGreaterThan(draw(Self.lists, name: "lists"), 300)
        XCTAssertGreaterThan(draw(Self.quoteAndTables, name: "quote-tables"), 200)
        XCTAssertGreaterThan(draw(Self.codeAndRest, name: "code"), 100)
    }

    func testListsQuotesCodeAndTablesInEachOtherDraw() {
        for (look, theme) in [("dark", Theme.hive), ("light", .hiveLight)] {
            XCTAssertGreaterThan(draw(Self.nested, name: "nested-\(look)", theme: theme), 600)
            XCTAssertGreaterThan(draw(Self.quoteAndTables, name: "quote-tables-\(look)", theme: theme), 200)
        }
    }

    func testAnUnfinishedFenceAndAHalfTableDrawWithoutTrouble() {
        XCTAssertGreaterThan(draw("Look:\n\n| a | b |\n|---|---|\n| 1", name: "streaming-table"), 40)
        XCTAssertGreaterThan(draw("Look:\n```rust\nlet x = 1\nlet y", name: "streaming-fence"), 40)
    }
}
