import KtrlrCore
import SwiftUI

/// One tool call, quiet on the ground with no fill: a line with the tool, what it was given and how it ended; a tap opens the command, the diff and the output.
struct ToolCallRow: View {
    @Environment(\.theme) private var theme
    let id: String
    let tool: ChatTool
    let expanded: Bool
    let toggle: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button(action: toggle) {
                HStack(spacing: 8) {
                    Image(systemName: icon)
                        .font(.footnote)
                        .foregroundStyle(theme.color("muted"))
                        .frame(width: 18)
                    Text(tool.name).font(.footnote.weight(.medium)).foregroundStyle(theme.color("muted"))
                    Text(tool.summary)
                        .font(.footnote)
                        .foregroundStyle(theme.color("muted"))
                        .lineLimit(1)
                        .truncationMode(cut)
                    Spacer(minLength: 4)
                    if !tool.badge.isEmpty {
                        Text(tool.badge).font(.caption.monospacedDigit()).foregroundStyle(theme.color("dim"))
                    }
                    stateMark
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(theme.color("dim"))
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
                .padding(.vertical, 8)
                .padding(.horizontal, 2)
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

    private var details: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !tool.input.isEmpty {
                CodeBlock(text: tool.input)
            }
            ForEach(Array(tool.diffs.enumerated()), id: \.offset) { _, diff in
                DiffView(diff: diff)
            }
            if !tool.output.isEmpty {
                CodeBlock(text: tool.output, hidden: Int(tool.hiddenOutputLines))
            }
            if tool.input.isEmpty && tool.diffs.isEmpty && tool.output.isEmpty {
                Text(tool.state == .running ? "Still running" : "Nothing more to show")
                    .font(.caption)
                    .foregroundStyle(theme.color("dim"))
                    .padding(.horizontal, 10)
            }
        }
        .padding(.leading, 6)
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
            ProgressView().controlSize(.mini)
        case .done:
            EmptyView()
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

    private var icon: String {
        switch tool.kind {
        case "shell": "terminal"
        case "read", "write": "doc.text"
        case "edit": "pencil"
        case "grep", "glob": "magnifyingglass"
        case "web": "globe"
        case "todo": "checklist"
        case "agent": "person.2"
        case "skill": "lightbulb"
        default: "wrench.and.screwdriver"
        }
    }
}

/// A file's diff, inline: signs and tints for added and removed lines, cut at the core's 40 lines.
struct DiffView: View {
    @Environment(\.theme) private var theme
    let diff: ChatDiff

    var body: some View {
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
                    ForEach(Array(diff.hunks.enumerated()), id: \.offset) { _, hunk in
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
            if diff.hiddenLines > 0 {
                Text("\(diff.hiddenLines) more lines")
                    .font(.caption)
                    .foregroundStyle(theme.color("dim"))
                    .padding(8)
            }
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
