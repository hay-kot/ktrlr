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

/// Where the rows of the tree start. Each level stands further in than the one it belongs to.
enum TreeInset {
    /// Headings, and the end of every row.
    static let edge: CGFloat = 16
    static let session: CGFloat = 28
    /// A stopped session, under the row that folds it.
    static let stopped: CGFloat = 40
}

/// One agent or terminal under its session, in the tree and in the open branch.
struct PartRow: View {
    @Environment(\.theme) private var theme
    @Environment(\.dynamicTypeSize) private var typeSize
    let part: TreePart
    let isLast: Bool
    var isSelected = false
    /// Where the name of its session starts.
    var inset: CGFloat = TreeInset.edge
    var ink = "foreground"
    var words: [String] = []
    /// What the row is called now, and the field while it is renamed.
    var row: ActionRow?
    var lifecycle: SessionLifecycle?

    var body: some View {
        HStack(spacing: 10) {
            PartIcon(program: part.program)
            let font = Font.callout.weight(isSelected ? .semibold : .regular)
            if let lifecycle, let row, lifecycle.renaming == row {
                RenameField(lifecycle: lifecycle, font: font)
            } else {
                Text(highlighted(row.flatMap { lifecycle?.name(of: $0, part.name) } ?? part.name, words: words, theme: theme))
                    .font(font)
                    .foregroundStyle(theme.color(ink))
                    .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
            }
            Spacer(minLength: 8)
            if part.asks { AskMark() }
        }
        .padding(.leading, inset + 28)
        .padding(.trailing, TreeInset.edge)
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .background(alignment: .leading) {
            Connector(isLast: isLast)
                .stroke(theme.color("dim"), lineWidth: 1)
                .frame(width: 14)
                .padding(.leading, inset + 6)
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

/// A symbol in the column of the parts' icons, as large as they are at every text size.
struct RowIcon: View {
    @Environment(\.theme) private var theme
    @ScaledMetric(relativeTo: .body) private var size: CGFloat = 16
    let name: String

    var body: some View {
        Image(systemName: name)
            .resizable().scaledToFit()
            .foregroundStyle(theme.color("muted"))
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// A row of the tree that opens something. While it is renamed it holds a field and is no button, and while another one is, a tap on it
/// only saves that name.
struct TreeButton<Label: View>: View {
    @Environment(HubStore.self) private var store
    let row: ActionRow
    let lifecycle: SessionLifecycle
    /// The row in words and its test id. They go on the button only: on the row they would also rename the field in it.
    let spoken: String
    let identifier: String
    var isSelected = false
    let action: () -> Void
    @ViewBuilder let label: Label

    var body: some View {
        if lifecycle.renaming == row {
            label
        } else {
            Button(action: action) { label }
                .buttonStyle(TreeRowStyle())
                .disabled(!store.canWrite || lifecycle.renaming != nil)
                .accessibilityLabel(spoken)
                .accessibilityAddTraits(isSelected ? .isSelected : [])
                .accessibilityIdentifier(identifier)
        }
    }
}

/// A full-width row: it shows a press as a tone over its ground.
struct TreeRowStyle: ButtonStyle {
    @Environment(\.theme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(configuration.isPressed ? theme.color("row_step") : .clear)
    }
}

/// A section of the tree: a band across the screen that stays at the top while its rows scroll, with a tap to fold them.
struct SectionBand: View {
    @Environment(\.theme) private var theme
    let title: String
    let count: Int
    let isOpen: Bool
    /// Nil while the filter decides what shows.
    var toggle: (() -> Void)?

    var body: some View {
        Button { withAnimation(.snappy(duration: 0.2)) { toggle?() } } label: {
            HStack(spacing: 10) {
                Text(title)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(theme.color("foreground"))
                Spacer(minLength: 8)
                Text("\(count)")
                    .font(.subheadline.monospacedDigit())
                    .foregroundStyle(theme.color("muted"))
                FoldArrow(isOpen: isOpen).opacity(toggle == nil ? 0 : 1)
            }
            .lineLimit(1)
            .padding(.horizontal, TreeInset.edge)
            .frame(maxWidth: .infinity, minHeight: 48)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .disabled(toggle == nil)
        .textCase(nil)
        .background(theme.color("section_header"))
        // The line above lies on the one below the last band, so two folded bands share one.
        .overlay(alignment: .top) { Hairline().offset(y: -0.5) }
        .overlay(alignment: .bottom) { Hairline() }
        .listRowInsets(EdgeInsets())
        .accessibilityAddTraits(.isHeader)
        .accessibilityLabel("\(title), \(count)")
        .accessibilityValue(isOpen ? "Open" : "Folded")
        .accessibilityIdentifier("section-\(title)")
    }
}

/// The arrow of a fold at the end of its row: down while open, right while folded, as on the desktop.
struct FoldArrow: View {
    @Environment(\.theme) private var theme
    let isOpen: Bool

    var body: some View {
        Image(systemName: "chevron.right")
            .font(.footnote.weight(.semibold))
            .foregroundStyle(theme.color("muted"))
            .rotationEffect(.degrees(isOpen ? 90 : 0))
            .accessibilityHidden(true)
    }
}

/// The quiet row that folds the stopped sessions of a repository or workspace. One with nothing running is this row alone, with its name,
/// so it does not read as a heading over running work.
struct StoppedRow: View {
    @Environment(\.theme) private var theme
    var place: AttributedString?
    let stopped: String
    let isOpen: Bool
    /// Nil while the filter holds it open.
    var toggle: (() -> Void)?

    var body: some View {
        Button { withAnimation(.snappy(duration: 0.2)) { toggle?() } } label: {
            HStack(spacing: 10) {
                if let place {
                    Text(place).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 8)
                }
                Text(stopped).lineLimit(1).fixedSize()
                FoldArrow(isOpen: isOpen).opacity(toggle == nil ? 0 : 1)
                if place == nil { Spacer(minLength: 0) }
            }
            .font(.footnote)
            .foregroundStyle(theme.color("muted"))
            .padding(.leading, place == nil ? TreeInset.session : TreeInset.edge)
            .padding(.trailing, TreeInset.edge)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .disabled(toggle == nil)
        .accessibilityLabel([place.map { String($0.characters) }, stopped].compactMap { $0 }.joined(separator: ", "))
        .accessibilityValue(isOpen ? "Open" : "Folded")
    }
}

/// A machine's name over its rows, only where a section has rows of another machine than the hub.
struct MachineHeading: View {
    @Environment(\.theme) private var theme
    let name: String
    var isOffline = false

    var body: some View {
        HStack(spacing: 6) {
            Text(name)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
            if isOffline {
                let entry = StatusTable.linkEntry("offline")
                StatusMark(entry: entry, size: 12)
                Text("offline")
                    .font(.footnote)
                    .foregroundStyle(theme.color(entry.token))
            }
        }
        .lineLimit(1)
        .padding(.horizontal, TreeInset.edge)
        .padding(.top, 14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isHeader)
        .accessibilityLabel(isOffline ? "\(name), offline" : name)
    }
}

extension Text {
    /// A repository's or workspace's name over its sessions.
    func groupHeading(_ theme: Theme) -> some View {
        font(.footnote.weight(.semibold))
            .foregroundStyle(theme.color("muted"))
            .lineLimit(1)
            .truncationMode(.middle)
            .padding(.horizontal, TreeInset.edge)
            .padding(.top, 14)
            .padding(.bottom, 2)
            .frame(maxWidth: .infinity, alignment: .leading)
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
            // Room for the connection strip, kept also without it, so it never covers the last row and nothing moves when it comes.
            .contentMargins(.bottom, ConnectionStrip.height, for: .scrollContent)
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
