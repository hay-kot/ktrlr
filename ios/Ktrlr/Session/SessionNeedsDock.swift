import KtrlrCore
import SwiftUI

/// What waits on the person on the part on screen: its own questions, and the session's questions that no part asks. Which items those are
/// is the core's rule (`partNeeds`).
struct SessionNeedsDock: View {
    let items: [NeedsYouItem]

    var body: some View {
        if !items.isEmpty {
            FittedScroll {
                VStack(spacing: 8) {
                    ForEach(items, id: \.id) { item in
                        SessionNeedsCard(item: item)
                    }
                }
            }
            .accessibilityIdentifier("session-needs")
        }
    }
}

/// As tall as its content while there is room, and a scroll view in the room there is when the content is taller. `ViewThatFits` would swap
/// two copies of the content, and the text the person types goes with the copy.
struct FittedScroll<Content: View>: View {
    @ViewBuilder let content: Content
    @State private var height: CGFloat = 0

    var body: some View {
        ScrollView {
            content.onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: height)
    }
}

private struct SessionNeedsCard: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let item: NeedsYouItem

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            QuestionHeader(title: item.askedBy, tag: item.header)
            Text(item.question)
                .font(.subheadline)
                .foregroundStyle(theme.color("foreground"))
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
            store.questionOptions(for: item, idStem: "session-needs-option-\(item.id)")
            QuestionFailure(message: store.answerFailure(item), typed: store.unsentWords(item))
        }
        .padding(12)
        .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.color("border"), lineWidth: 1))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(item.askedBy)
        .accessibilityIdentifier("session-needs-\(item.id)")
    }
}

extension HubStore {
    /// The items that lie over the terminal at `address`.
    func docked(_ items: [NeedsYouItem], over address: String) -> [NeedsYouItem] {
        items.filter { $0.terminal != address || $0.takesAnswer || answerFailure($0) != nil }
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
