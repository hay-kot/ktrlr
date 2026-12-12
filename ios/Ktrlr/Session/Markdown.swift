import KtrlrCore
import SwiftUI

enum Markdown {
    /// Styled runs from the core's parse as one string. Links take the theme's accent, inline code its code colours; a link whose url has no
    /// scheme (a relative path) shows as plain text because there is nothing for the system browser to open.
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
            if let text = run.link, let url = URL(string: text), url.scheme != nil {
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
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        guard lines.count > limit else { return (text, 0) }
        return (lines.prefix(limit).joined(separator: "\n"), lines.count - limit)
    }

    static let codeLineLimit = 40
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

/// Content that scrolls sideways when it is wider than the pane and fills the pane when it is narrower, so a row's tint reaches both
/// edges. Output and code keep their line breaks: wrapped columns and paths are hard to read.
struct HorizontalCode<Content: View>: View {
    @State private var width: CGFloat = 0
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            content
                .fixedSize(horizontal: true, vertical: false)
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
    var hidden: Int = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HorizontalCode {
                Text(text)
                    .font(.system(.footnote, design: .monospaced))
                    .lineSpacing(1)
                    .foregroundStyle(theme.color("code_foreground"))
            }
            .accessibilityIdentifier("chat-code-scroll")
            if hidden > 0 {
                Text("\(hidden) more lines").font(.caption).foregroundStyle(theme.color("dim"))
            }
        }
        .padding(8)
        .background(theme.color("code"), in: RoundedRectangle(cornerRadius: 8))
    }
}
