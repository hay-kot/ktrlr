import KtrlrCore
import SwiftUI

/// The `ktrl ask` questions and terminal menus of one session, shown inside that session's screen. Which items belong to a session is
/// the core's rule (`sessionNeeds`); a conversation's own question is docked by the chat from its view, so it is not repeated here.
struct SessionNeedsDock: View {
    @Environment(HubStore.self) private var store
    let session: String

    var body: some View {
        let items = sessionNeeds(items: store.needsYou, session: session)
        if !items.isEmpty {
            VStack(spacing: 8) {
                ForEach(items, id: \.id) { item in
                    SessionNeedsCard(item: item)
                }
            }
            .accessibilityIdentifier("session-needs")
        }
    }
}

private struct SessionNeedsCard: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let item: NeedsYouItem

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Asks", systemImage: "questionmark.bubble")
                .font(.caption.weight(.semibold))
                .foregroundStyle(theme.color("blocked"))
            Text(item.question)
                .font(.subheadline)
                .foregroundStyle(theme.color("foreground"))
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            ForEach(Array(item.options.enumerated()), id: \.offset) { index, option in
                if option.answer != nil {
                    AnswerOptionButton(item: item, index: index, option: option, style: .row)
                }
            }
            switch store.answerStates[item.id] {
            case .sent: Label("Sent", systemImage: "checkmark.circle").font(.subheadline).foregroundStyle(theme.color("muted"))
            case .elsewhere: Label("Answered elsewhere", systemImage: "checkmark.circle").font(.subheadline).foregroundStyle(theme.color("muted"))
            case .failed(_, let message): Text(message).font(.footnote).foregroundStyle(theme.color("danger"))
            default: EmptyView()
            }
        }
        .padding(12)
        .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.color("blocked").opacity(0.6), lineWidth: 1))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("session-needs-\(item.id)")
    }
}
