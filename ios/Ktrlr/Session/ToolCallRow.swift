import KtrlrCore
import SwiftUI

/// One tool call, quiet on the ground with no fill: a line with the tool, what it was given and how it ended; a tap opens the command, the
/// diff and the output. A finished call carries no mark, so the one that failed stands out.
struct ToolCallRow: View {
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let id: String
    let tool: ChatTool
    let expanded: Bool
    let toggle: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button(action: toggle) {
                HStack(spacing: 8) {
                    FoldChevron(open: expanded)
                    HStack(spacing: 8) {
                        Text(tool.name).fontWeight(.medium).lineLimit(1).layoutPriority(1)
                        if !tool.summary.isEmpty {
                            Text(tool.summary)
                                .fontDesign(tool.summaryIsCode ? .monospaced : nil)
                                .lineLimit(1)
                                .truncationMode(cut)
                        }
                    }
                    .runningLight(tool.state == .running, rest: "muted")
                    // Over the spacer, or the stack offers the words only half the room and cuts them.
                    .layoutPriority(1)
                    if !tool.badge.isEmpty {
                        badge.font(.caption.monospacedDigit()).lineLimit(1).layoutPriority(2)
                    }
                    Spacer(minLength: 0)
                    // Its place stays, so nothing moves when a call ends.
                    stateMark.frame(minWidth: 18).layoutPriority(2)
                }
                .font(.footnote)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(tool.name) \(tool.summary), \(stateWord)")
            .accessibilityHint(expanded ? "Closes the details" : "Opens the details")
            .accessibilityAddTraits(.isButton)
            .accessibilityIdentifier("chat-tool-\(id)")

            if expanded {
                details
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("chat-tool-body-\(id)")
            }
        }
    }

    /// An edit's counts in the diff's colours, anything else quiet.
    private var badge: Text {
        guard tool.kind == "edit" else { return Text(tool.badge).foregroundStyle(theme.color("dim")) }
        var words = AttributedString()
        for (index, part) in tool.badge.split(separator: " ").enumerated() {
            var piece = AttributedString((index > 0 ? " " : "") + part)
            piece.foregroundColor = theme.color(part.hasPrefix("+") ? "git_added" : "git_removed")
            words.append(piece)
        }
        return Text(words)
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !tool.plan.isEmpty {
                MarkdownText(text: tool.plan).foregroundStyle(theme.color("foreground"))
            }
            if !tool.input.isEmpty {
                CodeBlock(text: tool.input)
            }
            ForEach(Array(tool.diffs.enumerated()), id: \.offset) { _, diff in
                DiffView(diff: diff)
            }
            if !tool.output.isEmpty {
                CodeBlock(text: tool.output, hidden: Int(tool.hiddenOutputLines))
            }
            if tool.plan.isEmpty && tool.input.isEmpty && tool.diffs.isEmpty && tool.output.isEmpty {
                Text(tool.state == .running ? "Still running" : "Nothing more to show")
                    .font(.caption)
                    .foregroundStyle(theme.color("dim"))
                    .padding(.horizontal, 10)
            }
        }
        .padding(.leading, 18)
    }

    /// Where a summary too long for the row is cut: a path keeps its file name, anything else keeps its start. A cut in the middle
    /// joined the two ends of a command into words that were never typed.
    private var cut: Text.TruncationMode {
        switch tool.kind {
        case "read", "write", "edit": .head
        default: .tail
        }
    }

    @ViewBuilder
    private var stateMark: some View {
        switch tool.state {
        case .running:
            // The light on its words says it runs.
            if reduceMotion { ProgressView().controlSize(.mini) } else { Color.clear.frame(width: 18, height: 0) }
        case .done:
            Color.clear.frame(width: 18, height: 0)
        case .failed:
            Image(systemName: "xmark.circle.fill").font(.footnote).foregroundStyle(theme.color("danger"))
        case .asking:
            Image(systemName: "exclamationmark.triangle.fill").font(.footnote).foregroundStyle(theme.color("blocked"))
        case .denied:
            Image(systemName: "minus.circle.fill").font(.footnote).foregroundStyle(theme.color("dim"))
        case .lost:
            Image(systemName: "questionmark.circle.fill").font(.footnote).foregroundStyle(theme.color("dim"))
        }
    }

    private var stateWord: String {
        switch tool.state {
        case .running: "running"
        case .done: "done"
        case .failed: "failed"
        case .asking: "waiting for you"
        case .denied: "declined"
        case .lost: "ended without a result"
        }
    }
}

/// A file's diff, inline: signs and tints for added and removed lines, cut at the core's 40 lines. A long one shows its first lines and a line that opens the rest.
struct DiffView: View {
    @Environment(\.theme) private var theme
    let diff: ChatDiff
    @State private var showAll = false

    /// The hunks up to `limit` lines in all, and how many lines they leave out.
    static func cut(_ hunks: [DiffHunk], limit: Int) -> (shown: [DiffHunk], hidden: Int) {
        var left = limit
        var shown: [DiffHunk] = []
        for hunk in hunks where left > 0 {
            shown.append(DiffHunk(header: hunk.header, lines: Array(hunk.lines.prefix(left))))
            left -= min(left, hunk.lines.count)
        }
        return (shown, hunks.reduce(0) { $0 + $1.lines.count } - (limit - left))
    }

    var body: some View {
        let cut = showAll ? (shown: diff.hunks, hidden: 0) : Self.cut(diff.hunks, limit: Markdown.foldedLines)
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(diff.path).font(.caption.weight(.semibold)).lineLimit(1).truncationMode(.head)
                    .accessibilityIdentifier("chat-diff-file")
                Spacer(minLength: 8)
                Text("+\(diff.added) \u{2212}\(diff.removed)").font(.caption.monospacedDigit()).foregroundStyle(theme.color("muted"))
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            HorizontalCode {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(cut.shown.enumerated()), id: \.offset) { _, hunk in
                        if !hunk.header.isEmpty {
                            Text(hunk.header)
                                .font(.system(.caption2, design: .monospaced))
                                .foregroundStyle(theme.color("diff_hunk"))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 2)
                        }
                        ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                            row(line)
                        }
                    }
                }
            }
            .accessibilityIdentifier("chat-diff-scroll")
            MoreLines(folded: cut.hidden, beyond: Int(diff.hiddenLines)) { showAll = true }
                .padding(.horizontal, 8)
        }
        .background(theme.color("code"), in: RoundedRectangle(cornerRadius: 8))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    /// One `Text` per line, with the sign and the code in their own colours: a stack per row made the layout of a 40-line diff take seconds.
    private func row(_ line: DiffLine) -> some View {
        let sign: String
        let tint: Color
        let signColor: String
        switch line.kind {
        case .added: (sign, tint, signColor) = ("+", theme.color("diff_added_bg"), "git_added")
        case .removed: (sign, tint, signColor) = ("\u{2212}", theme.color("diff_removed_bg"), "git_removed")
        case .context: (sign, tint, signColor) = (" ", .clear, "dim")
        }
        var marker = AttributedString(sign + " ")
        marker.foregroundColor = theme.color(signColor)
        var code = AttributedString(line.text)
        code.foregroundColor = theme.color("code_foreground")
        return Text(marker + code)
            .font(.system(.caption, design: .monospaced))
            .padding(.horizontal, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(tint)
    }
}
