import KtrlrCore
import SwiftUI

/// The person's message: the bubble, and over it the name line while the conversation is shared or has a guest's message, as the desktop
/// draws it. A guest chose its name, so it shows as plain text on one line. VoiceOver reads the sender with the words.
struct UserMessage: View {
    @Environment(\.theme) private var theme
    let turn: ChatTurn

    var body: some View {
        VStack(alignment: .trailing, spacing: 4) {
            if let sender = turn.sender, sender.starts {
                SenderLine(sender: sender).accessibilityHidden(true)
            }
            HStack {
                Spacer(minLength: 48)
                bubble
            }
        }
    }

    private var bubble: some View {
        PlainText(text: turn.text)
            .font(.body)
            .foregroundStyle(theme.color("foreground"))
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 16))
            .textSelection(.enabled)
            .modifier(SaidBy(sender: turn.sender, text: turn.text))
            .contextMenu {
                Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = turn.text }
            }
    }
}

/// One element for VoiceOver that names the sender before the words; a message without a sender reads as before.
private struct SaidBy: ViewModifier {
    let sender: ChatSender?
    let text: String

    func body(content: Content) -> some View {
        if let sender {
            content.accessibilityElement(children: .ignore).accessibilityLabel(Text(verbatim: senderSaid(sender, text)))
        } else {
            content
        }
    }
}

/// What VoiceOver reads for a message with a sender.
func senderSaid(_ sender: ChatSender, _ text: String) -> String {
    "\(sender.name): \(text)"
}

/// The sender's name and disc, at the bubble's trailing edge.
struct SenderLine: View {
    @Environment(\.theme) private var theme
    let sender: ChatSender

    var body: some View {
        HStack(spacing: 6) {
            Text(verbatim: sender.name)
                .font(.caption)
                .foregroundStyle(theme.color("muted"))
                .lineLimit(1)
                .truncationMode(.tail)
                // Stacked combining marks draw past one line's height.
                .clipped()
            GuestDisc(initials: sender.initials, series: sender.series)
        }
        .padding(.leading, 48)
        .accessibilityIdentifier("chat-sender")
    }
}

/// A person's initials in a disc: a guest of a live share in its `chart_<n>` colour, everyone else on a wash of the foreground.
struct GuestDisc: View {
    @Environment(\.theme) private var theme
    let initials: String
    let series: UInt8?

    var body: some View {
        let fill = series.map { "chart_\($0)" }
        Text(verbatim: initials)
            .font(.system(size: 9, weight: .semibold))
            .lineLimit(1)
            .foregroundStyle(fill.map { theme.ink(on: $0) } ?? theme.color("foreground"))
            .frame(width: 22, height: 22)
            .background(fill.map { theme.color($0) } ?? theme.color("foreground").opacity(0.14), in: Circle())
    }
}
