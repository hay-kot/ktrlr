import SwiftUI

/// A block of an agent's markdown, as the chat draws it. Inline styling (bold, italic, code, links) stays in the text and is
/// read by `AttributedString(markdown:)`; the blocks around it are the few shapes agents write: fenced code, headings, list items,
/// quotes and paragraphs.
enum MarkdownBlock: Equatable {
    case paragraph(String)
    case heading(level: Int, text: String)
    /// `marker` is a bullet or the item's own number (`1.`).
    case item(marker: String, text: String)
    case quote(String)
    case code(language: String?, text: String)
}

enum Markdown {
    static func blocks(_ text: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var fence: (language: String?, lines: [String])?

        func endParagraph() {
            if !paragraph.isEmpty { blocks.append(.paragraph(paragraph.joined(separator: "\n"))) }
            paragraph = []
        }

        for line in text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if var open = fence {
                if trimmed.hasPrefix("```") {
                    blocks.append(.code(language: open.language, text: open.lines.joined(separator: "\n")))
                    fence = nil
                } else {
                    open.lines.append(line)
                    fence = open
                }
                continue
            }
            if trimmed.hasPrefix("```") {
                endParagraph()
                let language = String(trimmed.dropFirst(3)).trimmingCharacters(in: .whitespaces)
                fence = (language.isEmpty ? nil : language, [])
            } else if trimmed.isEmpty {
                endParagraph()
            } else if let heading = headingOf(trimmed) {
                endParagraph()
                blocks.append(heading)
            } else if let item = itemOf(trimmed) {
                endParagraph()
                blocks.append(item)
            } else if trimmed.hasPrefix(">") {
                endParagraph()
                blocks.append(.quote(String(trimmed.dropFirst()).trimmingCharacters(in: .whitespaces)))
            } else {
                paragraph.append(trimmed)
            }
        }
        // A fence the agent has not closed yet (the answer is still streaming) is code to the end.
        if let open = fence { blocks.append(.code(language: open.language, text: open.lines.joined(separator: "\n"))) }
        endParagraph()
        return blocks
    }

    private static func headingOf(_ line: String) -> MarkdownBlock? {
        let hashes = line.prefix { $0 == "#" }.count
        guard (1...6).contains(hashes), line.dropFirst(hashes).first == " " else { return nil }
        return .heading(level: hashes, text: String(line.dropFirst(hashes)).trimmingCharacters(in: .whitespaces))
    }

    private static func itemOf(_ line: String) -> MarkdownBlock? {
        for bullet in ["- ", "* ", "+ "] where line.hasPrefix(bullet) {
            return .item(marker: "\u{2022}", text: String(line.dropFirst(2)))
        }
        let digits = line.prefix { $0.isNumber }
        guard !digits.isEmpty, digits.count <= 3 else { return nil }
        let rest = line.dropFirst(digits.count)
        guard rest.hasPrefix(". ") || rest.hasPrefix(") ") else { return nil }
        return .item(marker: "\(digits).", text: String(rest.dropFirst(2)))
    }

    /// Inline markdown with its line breaks kept; text that does not parse shows as it is. Inline code takes `code` colours.
    static func inline(_ text: String, code: Color? = nil, codeBackground: Color? = nil) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        var result = (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
        for run in result.runs where run.inlinePresentationIntent?.contains(.code) == true {
            result[run.range].font = .system(.body, design: .monospaced)
            if let code { result[run.range].foregroundColor = code }
            if let codeBackground { result[run.range].backgroundColor = codeBackground }
        }
        return result
    }
}

/// A message or answer drawn from its markdown.
struct MarkdownText: View {
    @Environment(\.theme) private var theme
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(Markdown.blocks(text).enumerated()), id: \.offset) { _, block in
                view(for: block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func inline(_ text: String) -> Text {
        Text(Markdown.inline(text, code: theme.color("inline_code_foreground"), codeBackground: theme.color("inline_code")))
    }

    @ViewBuilder
    private func view(for block: MarkdownBlock) -> some View {
        switch block {
        case .paragraph(let text):
            inline(text).textSelection(.enabled)
        case .heading(let level, let text):
            inline(text).font(level <= 2 ? .headline : .subheadline.weight(.semibold))
        case .item(let marker, let text):
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(marker).foregroundStyle(theme.color("muted"))
                inline(text)
            }
        case .quote(let text):
            HStack(spacing: 8) {
                Rectangle().fill(theme.color("border")).frame(width: 3)
                inline(text).foregroundStyle(theme.color("muted"))
            }
        case .code(_, let text):
            CodeBlock(text: text)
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
