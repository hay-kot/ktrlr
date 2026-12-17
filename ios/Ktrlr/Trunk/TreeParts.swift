import KtrlrCore
import SwiftUI

/// The icon of the program a part runs: an agent's own mark, or a terminal.
struct PartIcon: View {
    @Environment(\.theme) private var theme
    @ScaledMetric(relativeTo: .body) private var size: CGFloat = 16
    let program: String

    var body: some View {
        Group {
            switch program {
            case "claude", "codex", "pi":
                Image("agent-\(program)").resizable().scaledToFit()
            case "terminal":
                Image(systemName: "terminal").resizable().scaledToFit().foregroundStyle(theme.color("muted"))
            default:
                Image(systemName: "sparkle").resizable().scaledToFit().foregroundStyle(theme.color("muted"))
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// The one mark a row of the tree carries: something in it waits on the person.
struct AskMark: View {
    var body: some View {
        StatusMark(entry: StatusTable.agentEntry("blocked"), size: 14)
    }
}

/// The line from a session down to one of its parts. The last part's line ends at its row.
struct Connector: Shape {
    let isLast: Bool

    func path(in rect: CGRect) -> Path {
        let radius = min(5, rect.width)
        var path = Path()
        let bend = CGPoint(x: rect.minX, y: rect.midY - radius)
        path.move(to: CGPoint(x: rect.minX, y: rect.minY))
        // No stretch is drawn twice: overlapping strokes look thicker than the rest of the line.
        if isLast {
            path.addLine(to: bend)
        } else {
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.move(to: bend)
        }
        path.addQuadCurve(to: CGPoint(x: rect.minX + radius, y: rect.midY), control: CGPoint(x: rect.minX, y: rect.midY))
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.midY))
        return path
    }
}

/// One agent or terminal under its session, in the tree and in the open branch.
struct PartRow: View {
    @Environment(\.theme) private var theme
    @Environment(\.dynamicTypeSize) private var typeSize
    let part: TreePart
    let isLast: Bool
    var isSelected = false
    var words: [String] = []

    var body: some View {
        HStack(spacing: 10) {
            PartIcon(program: part.program)
            Text(highlighted(part.name, words: words, theme: theme))
                .font(.body.weight(isSelected ? .semibold : .regular))
                .foregroundStyle(theme.color("foreground"))
                .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
            Spacer(minLength: 8)
            if part.asks { AskMark() }
        }
        .padding(.leading, 44)
        .padding(.trailing, 16)
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .background(alignment: .leading) {
            Connector(isLast: isLast)
                .stroke(theme.color("dim"), lineWidth: 1)
                .frame(width: 14)
                .padding(.leading, 22)
        }
        .background(isSelected ? theme.color("selected") : .clear)
        .contentShape(Rectangle())
    }
}

extension TreePart {
    /// What VoiceOver says for a part: its name, what it is, where it stands in its session, and whether it waits.
    func spoken(position: Int, of count: Int, session: String) -> String {
        let kind = agent == nil ? "terminal" : "agent"
        let place = count > 1 ? "\(position) of \(count) in \(session)" : "in \(session)"
        return [name, kind, place, asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", ")
    }
}

/// `text` with what the filter's words match marked.
func highlighted(_ text: String, words: [String], theme: Theme) -> AttributedString {
    var marked = AttributedString(text)
    for word in words where !word.isEmpty {
        var from = marked.startIndex
        while from < marked.endIndex, let match = marked[from...].range(of: word, options: [.caseInsensitive]) {
            marked[match].backgroundColor = theme.color("search_match")
            from = match.upperBound
        }
    }
    return marked
}

/// A full-width row: it shows a press as a tone over its ground.
struct TreeRowStyle: ButtonStyle {
    @Environment(\.theme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(configuration.isPressed ? theme.color("row_step") : .clear)
    }
}

/// A machine's band over its part of the tree.
struct MachineBand: View {
    @Environment(\.theme) private var theme
    let name: String
    var isOffline = false

    var body: some View {
        HStack(spacing: 8) {
            Text(name)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(theme.color(isOffline ? "dim" : "foreground"))
            if isOffline {
                Text("offline")
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
            }
        }
        .textCase(nil)
        .lineLimit(1)
        .padding(.horizontal, 16)
        .padding(.vertical, 7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.color("section_header"))
        .overlay(alignment: .bottom) { Hairline() }
        .listRowInsets(EdgeInsets())
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isHeader)
        .accessibilityLabel(isOffline ? "\(name), offline" : name)
    }
}

struct Hairline: View {
    @Environment(\.theme) private var theme

    var body: some View {
        Rectangle().fill(theme.color("border")).frame(height: 0.5)
    }
}

extension View {
    /// A row of the tree in a plain list: full bleed, no separators, on the tree's ground.
    func treeRow() -> some View {
        listRowInsets(EdgeInsets())
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
    }

    /// The plain list the tree and the questions sit in.
    func treeList() -> some View {
        listStyle(.plain)
            .listSectionSpacing(0)
            .contentMargins(.top, 0, for: .scrollContent)
            .scrollContentBackground(.hidden)
            .environment(\.defaultMinListRowHeight, 1)
            .environment(\.defaultMinListHeaderHeight, 1)
    }
}

extension DeviceManager {
    /// A machine as the phone names it: the hub by the name of the device it was added as.
    func label(of machine: String) -> String {
        machine == "local" ? store.active?.name ?? machineLabel(machine: machine) : machineLabel(machine: machine)
    }
}
