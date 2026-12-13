import KtrlrCore
import SwiftUI

/// The agent's commands over the composer while the draft is one word that starts with `/`. The core decides when it shows and
/// what it lists (`commandMenu`); this draws it. Rows past what fits scroll inside the card, so the transcript keeps its room.
struct CommandMenuView: View {
    @Environment(\.theme) private var theme
    let menu: ChatCommandMenu
    let pick: (ChatCommand) -> Void
    @State private var listHeight: CGFloat = 0

    static let maxHeight: CGFloat = 264

    var body: some View {
        // Measured, not left to the scroll view: a ScrollView takes all the height it is offered, so a short list would leave the
        // card at its largest with the rows floating in it.
        ScrollView {
            list.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { listHeight = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        // A cap, not a height: with the keyboard up the composer keeps its size and the menu takes what is left.
        .frame(maxHeight: min(listHeight, Self.maxHeight))
        .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).stroke(theme.color("panel_border"), lineWidth: 0.5))
        .shadow(color: theme.color("shadow").opacity(0.18), radius: 10, y: 3)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("command-menu")
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let note = menu.note {
                Text(note)
                    .font(.footnote)
                    .foregroundStyle(theme.color("dim"))
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .padding(.horizontal, 14)
                    .accessibilityIdentifier("command-menu-note")
            }
            ForEach(menu.rows, id: \.insert) { command in
                row(command)
            }
        }
        .padding(.vertical, 4)
    }

    private func row(_ command: ChatCommand) -> some View {
        Button { pick(command) } label: {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(command.insert)
                        .font(.body.monospaced().weight(.medium))
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(1)
                    if !command.detail.isEmpty {
                        Text(command.detail)
                            .font(.footnote)
                            .foregroundStyle(theme.color("dim"))
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 8)
                if let tag = Self.tag(command.kind) {
                    Text(tag).font(.caption).foregroundStyle(theme.color("dim"))
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("command-\(command.name)")
    }

    /// The desktop's tags, less "Command": most rows are commands, so only the others say what they are.
    static func tag(_ kind: ChatCommandKind) -> String? {
        switch kind {
        case .command: nil
        case .skill: "Skill"
        case .terminal: "Terminal"
        }
    }
}
