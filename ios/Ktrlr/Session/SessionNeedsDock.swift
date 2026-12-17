import KtrlrCore
import SwiftUI

/// What waits on the person in one session, shown inside that session's screen: its `ktrl ask` questions, its terminal menus and the
/// requests of agents whose chat is not on screen. Which items belong is the core's rule (`sessionNeeds`); the shown chat docks its own
/// agent's request from its view, so it is not repeated here.
struct SessionNeedsDock: View {
    @Environment(HubStore.self) private var store
    let session: String
    /// The agent whose conversation is on screen, nil on a terminal.
    var chatAgent: String?

    var body: some View {
        let items = sessionNeeds(items: store.needsYou, session: session, chatAgent: chatAgent)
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
        VStack(alignment: .leading, spacing: 8) {
            QuestionHeader(title: item.askedBy, tag: item.source == .ask ? item.header : nil)
            Text(item.question)
                .font(.subheadline)
                .foregroundStyle(theme.color("foreground"))
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            store.questionOptions(for: item, idStem: "session-needs-option-\(item.id)")
            QuestionStatus(state: store.answerStates[item.id])
        }
        .padding(12)
        .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.color("border"), lineWidth: 1))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(item.askedBy)
        .accessibilityIdentifier("session-needs-\(item.id)")
    }
}

extension NeedsYouItem {
    /// Who asks, for a card inside the session. It names the agent also when the session has no other one that waits: the card can sit
    /// under the chat of a different agent and would read as that agent's question.
    var askedBy: String {
        if let agent { return "\(agent) asks" }
        return source == .ask ? "Asks" : "Waiting"
    }
}
