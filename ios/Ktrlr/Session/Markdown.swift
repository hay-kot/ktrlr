import KtrlrCore
import SwiftUI

enum Markdown {
    /// Styled runs from the core's parse as one string. Links take the theme's accent, inline code its code colours; a link whose url has no
    /// scheme (a relative path) shows as plain text because there is nothing for the system browser to open, and so does one of Ktrlr's own.
    static func inline(_ runs: [MdRun], link: Color? = nil, code: Color? = nil, codeBackground: Color? = nil) -> AttributedString {
        var result = AttributedString()
        for run in runs {
            var piece = AttributedString(run.text)
            var intent: InlinePresentationIntent = []
            if run.bold { intent.insert(.stronglyEmphasized) }
            if run.italic { intent.insert(.emphasized) }
            if run.code { intent.insert(.code) }
            if !intent.isEmpty { piece.inlinePresentationIntent = intent }
            if run.strike { piece.strikethroughStyle = .single }
            if run.code {
                piece.font = .system(.body, design: .monospaced)
                if let code { piece.foregroundColor = code }
                if let codeBackground { piece.backgroundColor = codeBackground }
            }
            if let url = run.link.flatMap(URL.init(written:)) {
                piece.link = url
                piece.underlineStyle = .single
                if let link { piece.foregroundColor = link }
            }
            result.append(piece)
        }
        return result
    }

    /// The first `limit` lines of `text` and how many lines were left out.
    static func cut(_ text: String, limit: Int = codeLineLimit) -> (shown: String, hidden: Int) {
        let lines = text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        guard lines.count > limit else { return (text, 0) }
        return (lines.prefix(limit).joined(separator: "\n"), lines.count - limit)
    }

    static let codeLineLimit = 40
    /// Bytes that one `Text` lays out quickly, whatever is in them: the size of the core's pieces.
    static let onePiece = 4096
    /// Lines of a long text that a tap adds.
    static let pageLines = 500
    /// What an opened tool call shows of a long output or diff before a tap on the rest.
    static let foldedLines = 10
}

/// The parse of each reply text, kept so a redraw of the transcript does not parse again. A streaming reply has a new text for every
/// update, so the cache is small and drops the oldest entries first.
@MainActor
enum MarkdownCache {
    private static var blocks: [String: [MdBlock]] = [:]
    private static var order: [String] = []
    private static let capacity = 128

    static func parse(_ text: String) -> [MdBlock] {
        if let hit = blocks[text] { return hit }
        let parsed = parseMarkdown(text: text)
        blocks[text] = parsed
        order.append(text)
        if order.count > capacity { blocks[order.removeFirst()] = nil }
        return parsed
    }
}

/// A message or answer drawn from its markdown.
struct MarkdownText: View {
    let text: String

    var body: some View {
        MarkdownBlocksView(blocks: MarkdownCache.parse(text), path: "md", spacing: 12)
    }
}

/// Text without formatting. A long one is drawn in pieces and a page at a time: laying out all of it takes seconds.
struct PlainText: View {
    let text: String
    @State private var lines = Markdown.pageLines

    var body: some View {
        if text.utf8.count <= Markdown.onePiece {
            Text(text)
        } else {
            let page = plainPage(text: text, lines: UInt32(lines))
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(page.pieces.enumerated()), id: \.offset) { Text($1) }
                MoreLines(folded: Int(page.hiddenLines), beyond: 0) { lines += Markdown.pageLines }
            }
        }
    }
}

/// Content that scrolls sideways when it is wider than the pane and fills the pane when it is narrower, so a row's tint reaches both
/// edges. Output and code keep their line breaks: wrapped columns and paths are hard to read.
struct HorizontalCode<Content: View>: View {
    @State private var width: CGFloat = 0
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            content
                .fixedSize()
                .frame(minWidth: width, alignment: .leading)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .onScrollGeometryChange(for: CGFloat.self) { $0.containerSize.width } action: { _, new in width = new }
    }
}

/// Monospaced text on the theme's code ground, one line per line of the source, scrolled sideways when a line is long.
struct CodeBlock: View {
    @Environment(\.theme) private var theme
    let text: String
    /// Lines the core cut from the end.
    var hidden: Int = 0
    @State private var showAll = false

    var body: some View {
        let cut = showAll ? (shown: text, hidden: 0) : Markdown.cut(text, limit: Markdown.foldedLines)
        VStack(alignment: .leading, spacing: 4) {
            HorizontalCode {
                Text(cut.shown)
                    .font(.system(.footnote, design: .monospaced))
                    .lineSpacing(1)
                    .foregroundStyle(theme.color("code_foreground"))
            }
            .accessibilityIdentifier("chat-code-scroll")
            MoreLines(folded: cut.hidden, beyond: hidden) { showAll = true }
        }
        .padding(8)
        .background(theme.color("code"), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// The last line of a long output or diff: how many lines it leaves out. While some of them are here to show, a tap shows them.
struct MoreLines: View {
    @Environment(\.theme) private var theme
    /// Lines a tap shows.
    let folded: Int
    /// Lines the core never sent.
    let beyond: Int
    let show: () -> Void
    @Environment(\.transcriptReader) private var reader

    var body: some View {
        let count = folded + beyond
        if count > 0 {
            let words = Text(count == 1 ? "1 more line" : "\(count) more lines").font(.caption).foregroundStyle(theme.color("dim"))
            if folded > 0 {
                Button {
                    if let reader { reader.open(show) } else { withFold(show) }
                } label: {
                    words.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("chat-more-lines")
            } else {
                words.padding(.vertical, 8)
            }
        }
    }
}
