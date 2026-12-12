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
        VStack(alignment: .leading, spacing: 8) {
            QuestionHeader(title: item.source == .ask ? "Asks" : "Waiting", tag: item.source == .ask ? item.header : nil)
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
        .accessibilityIdentifier("session-needs-\(item.id)")
    }
}
