import KtrlrCore
import SwiftUI

/// One session: its status as a shape and a word (both from the status table), its name, branch and pull request, and its age.
struct SessionRow: View {
    @Environment(\.theme) private var theme
    let session: Session

    var body: some View {
        HStack(spacing: 12) {
            StatusMark(entry: status, size: 18)
            VStack(alignment: .leading, spacing: 3) {
                Text(session.name)
                    .font(.body.weight(.medium))
                    .lineLimit(1)
                if !detail.isEmpty {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 3) {
                Text(status?.label ?? session.state.capitalized)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(status.map { theme.color($0.token) } ?? Color.secondary)
                HStack(spacing: 6) {
                    if session.machine != "local" {
                        MachineChip(name: session.machine)
                    }
                    if session.updatedMs > 0 {
                        Text(Date(timeIntervalSince1970: Double(session.updatedMs) / 1000), format: .relative(presentation: .numeric, unitsStyle: .narrow))
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private var status: StatusEntry? { StatusTable.agentEntry(session.status) }

    /// Branch and pull request, or what a chat is.
    private var detail: String {
        var parts: [String] = []
        if let branch = session.branch, !branch.isEmpty {
            parts.append(branch)
        } else if session.kind == "chat" {
            parts.append("chat")
        }
        if let pr = session.pr {
            let state = pr.draft && pr.state == "open" ? "draft" : pr.state
            let checks = pr.checks.flatMap { StatusTable.ci[$0]?.label }
            parts.append(["#\(pr.number)", StatusTable.pr[state]?.label.map { $0.lowercased() }, checks].compactMap { $0 }.joined(separator: " "))
        }
        return parts.joined(separator: " \u{00b7} ")
    }
}

/// The machine a row is on, shown only for rows that are not on the hub itself.
struct MachineChip: View {
    let name: String

    var body: some View {
        Text(name)
            .font(.caption2.weight(.medium))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 6)
            .padding(.vertical, 1)
            .background(.quaternary, in: Capsule())
    }
}

/// A terminal that no session owns.
struct LooseTerminalRow: View {
    let terminal: LooseTerminal
    /// Why the row cannot be opened, shown under the name.
    var note: String?

    var body: some View {
        HStack(spacing: 12) {
            StatusMark(entry: StatusTable.agentEntry(terminal.status), size: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(terminal.name)
                    .font(.body.weight(.medium))
                    .lineLimit(1)
                if let note {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 8)
            if terminal.machine != "local" {
                MachineChip(name: terminal.machine)
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}
