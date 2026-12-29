import KtrlrCore
import SwiftUI

/// The blocks of a parsed reply, one view each. The transcript never scrolls sideways as a whole: code and wide tables scroll inside
/// their own box.
struct MarkdownBlocksView: View {
    let blocks: [MdBlock]
    let path: String
    let spacing: CGFloat

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                MarkdownBlockView(block: block, path: "\(path)-\(index)")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct MarkdownBlockView: View {
    @Environment(\.theme) private var theme
    let block: MdBlock
    let path: String

    private func inline(_ runs: [MdRun]) -> Text {
        Text(Markdown.inline(runs, link: theme.color("accent"), code: theme.color("inline_code_foreground"), codeBackground: theme.color("inline_code")))
    }

    var body: some View {
        switch block {
        case .paragraph(let runs):
            inline(runs).textSelection(.enabled)
        case .heading(let level, let runs):
            inline(runs).font(Self.headingFont(level)).textSelection(.enabled)
        case .code(let language, let text):
            MarkdownCode(language: language, text: text, id: path)
        case .quote(let blocks):
            Beside(spacing: 10, alignment: .top) {
                Rectangle().fill(theme.color("border")).frame(width: 3)
                MarkdownBlocksView(blocks: blocks, path: path, spacing: 8)
                    .foregroundStyle(theme.color("muted"))
            }
        case .list(let ordered, let start, let items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                    MarkdownListItem(item: item, marker: ordered ? "\(Int(start) + index)." : nil, path: "\(path)-\(index)")
                }
            }
        case .table(let aligns, let header, let rows):
            MarkdownTable(aligns: aligns, header: header, rows: rows)
        case .plain(let text):
            PlainText(text: text).textSelection(.enabled)
        case .rule:
            Rectangle().fill(theme.color("border")).frame(height: 1).padding(.vertical, 4)
        }
    }

    static func headingFont(_ level: UInt8) -> Font {
        switch level {
        case 1: .title3.weight(.bold)
        case 2: .headline
        default: .subheadline.weight(.semibold)
        }
    }
}

/// A list item: a bullet, its own number, or a read-only checkbox for a task, then its blocks (which may hold a nested list).
private struct MarkdownListItem: View {
    @Environment(\.theme) private var theme
    let item: MdItem
    let marker: String?
    let path: String

    var body: some View {
        Beside(spacing: 8, alignment: .firstTextBaseline) {
            leading
            MarkdownBlocksView(blocks: item.blocks, path: path, spacing: 6)
        }
    }

    @ViewBuilder
    private var leading: some View {
        if let checked = item.checked {
            Image(systemName: checked ? "checkmark.square.fill" : "square")
                .foregroundStyle(checked ? theme.color("accent") : theme.color("dim"))
                .accessibilityLabel(checked ? "Done" : "Not done")
        } else if let marker {
            Text(marker).monospacedDigit().foregroundStyle(theme.color("muted")).frame(minWidth: 20, alignment: .trailing)
        } else {
            Text("\u{2022}").foregroundStyle(theme.color("muted")).frame(minWidth: 20, alignment: .trailing)
        }
    }
}

/// A fenced code block: the language and a copy button above monospaced text that scrolls sideways. A long block shows its first lines
/// and a "more lines" line that opens the next ones; copy always takes the whole text.
private struct MarkdownCode: View {
    @Environment(\.theme) private var theme
    let language: String?
    let text: String
    let id: String
    @Environment(\.transcriptReader) private var reader
    @State private var lines = Markdown.codeLineLimit

    var body: some View {
        let cut = Markdown.cut(text, limit: lines)
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language ?? "").font(.system(.caption, design: .monospaced)).foregroundStyle(theme.color("dim"))
                Spacer(minLength: 0)
                CopyButton(text: text, id: id, alignment: .trailing)
            }
            .padding(.leading, 8)
            .padding(.trailing, 4)
            HorizontalCode {
                Text(cut.shown)
                    .font(.system(.footnote, design: .monospaced))
                    .lineSpacing(1)
                    .foregroundStyle(theme.color("code_foreground"))
                    .padding(.horizontal, 8)
            }
            .accessibilityIdentifier("chat-code-scroll")
            if cut.hidden > 0 {
                Button("\(cut.hidden) more lines") {
                    let more = { lines += Markdown.pageLines }
                    if let reader { reader.open(more) } else { withFold(more) }
                }
                    .font(.caption)
                    .foregroundStyle(theme.color("dim"))
                    .padding(.horizontal, 8)
                    .frame(minHeight: 48, alignment: .leading)
                    .accessibilityIdentifier("chat-code-more")
            }
        }
        .padding(.bottom, 8)
        .background(theme.color("code"), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// A table that keeps its columns: it scrolls sideways when wider than the screen, and a cell wraps only past `cap` points so one long
/// cell does not push the rest off screen.
struct MarkdownTable: View {
    @Environment(\.theme) private var theme
    let aligns: [MdAlign?]
    let header: MdRow
    let rows: [MdRow]

    static let cellCap: CGFloat = 240

    var body: some View {
        HorizontalCode {
            Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
                GridRow { ForEach(Array(header.cells.enumerated()), id: \.offset) { cell($1, row: 0, column: $0) } }
                ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                    GridRow { ForEach(Array(row.cells.enumerated()), id: \.offset) { cell($1, row: index + 1, column: $0) } }
                }
            }
            // Cells stretch to their row, which makes the grid vertically flexible; a horizontal ScrollView would then fill the height it is offered.
            .fixedSize(horizontal: false, vertical: true)
            .clipShape(RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(theme.color("border"), lineWidth: 1))
        }
        .accessibilityIdentifier("chat-table-scroll")
    }

    private func cell(_ cell: MdCell, row: Int, column: Int) -> some View {
        let align = column < aligns.count ? aligns[column] : nil
        let text = Text(Markdown.inline(cell.runs, link: theme.color("accent"), code: theme.color("inline_code_foreground"), codeBackground: theme.color("inline_code")))
        return CappedWidth(cap: Self.cellCap) {
            text
                .font(.footnote)
                .fontWeight(row == 0 ? .semibold : .regular)
                .multilineTextAlignment(Self.textAlignment(align))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: Self.frameAlignment(align))
        .background(row == 0 ? theme.color("raised") : Color.clear)
        .overlay(alignment: .top) { if row > 0 { Rectangle().fill(theme.color("border")).frame(height: 1) } }
        .overlay(alignment: .leading) { if column > 0 { Rectangle().fill(theme.color("border")).frame(width: 1) } }
    }

    static func textAlignment(_ align: MdAlign?) -> TextAlignment {
        switch align {
        case .center: .center
        case .right: .trailing
        default: .leading
        }
    }

    static func frameAlignment(_ align: MdAlign?) -> Alignment {
        switch align {
        case .center: .top
        case .right: .topTrailing
        default: .topLeading
        }
    }
}

/// Sizes its one child at its natural width up to `cap`, then wraps it at `cap`.
struct CappedWidth: Layout {
    let cap: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let ideal = child.sizeThatFits(.unspecified)
        return ideal.width <= cap ? ideal : child.sizeThatFits(ProposedViewSize(width: cap, height: nil))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}

/// A mark (a quote's bar, a list item's bullet) with its blocks to the right of it. A stack asks each child for its size several times,
/// which multiplies with every nested quote or list; this asks once per width.
struct Beside: Layout {
    let spacing: CGFloat
    let alignment: VerticalAlignment

    private func parts(_ proposal: ProposedViewSize, _ subviews: Subviews) -> (gutter: CGFloat, content: ProposedViewSize, drop: CGFloat, lift: CGFloat, size: CGSize) {
        let mark = subviews[0].dimensions(in: .unspecified)
        let gutter = mark.width + spacing
        let content = ProposedViewSize(width: proposal.width.map { max(0, $0 - gutter) }, height: nil)
        let body = subviews[1].dimensions(in: content)
        guard alignment == .firstTextBaseline else { return (gutter, content, 0, 0, CGSize(width: gutter + body.width, height: max(mark.height, body.height))) }
        let shift = body[alignment] - mark[alignment]
        let drop = max(0, shift), lift = max(0, -shift)
        return (gutter, content, drop, lift, CGSize(width: gutter + body.width, height: max(drop + mark.height, lift + body.height)))
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { parts(proposal, subviews).size }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let p = parts(ProposedViewSize(width: bounds.width, height: nil), subviews)
        let markHeight = alignment == .firstTextBaseline ? nil : bounds.height
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.minY + p.drop), proposal: ProposedViewSize(width: nil, height: markHeight))
        subviews[1].place(at: CGPoint(x: bounds.minX + p.gutter, y: bounds.minY + p.lift), proposal: p.content)
    }
}
