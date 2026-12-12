import KtrlrCore
import SwiftUI

/// The agent's question or permission request, above the composer. A tap on an option sends the answer; a request the phone cannot
/// answer (several questions, a multi-pick) says where to answer it.
struct AskDock: View {
    @Environment(\.theme) private var theme
    let ask: ChatAsk
    let enabled: Bool
    let sent: Bool
    let answering: Bool
    let pick: (NeedsYouOption) -> Void

    private var answerable: Bool { ask.options.contains { $0.answer != nil } }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label(ask.source == .permission ? "Asks to run" : "Asks", systemImage: ask.source == .permission ? "lock.shield" : "questionmark.bubble")
                .font(.caption.weight(.semibold))
                .foregroundStyle(theme.color("blocked"))
            Text(ask.question)
                .font(.subheadline)
                .foregroundStyle(theme.color("foreground"))
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
                .accessibilityIdentifier("chat-ask-question")
            if sent {
                Label("Sent", systemImage: "checkmark.circle")
                    .font(.subheadline)
                    .foregroundStyle(theme.color("muted"))
                    .accessibilityIdentifier("chat-ask-sent")
            } else if answerable {
                QuestionOptions(
                    choices: ask.options.map { QuestionChoice(label: $0.label, detail: $0.detail, enabled: $0.answer != nil) }, enabled: enabled && !answering,
                    idStem: "chat-ask-option", pick: { index in pick(ask.options[index]) }, submit: { _, _ in })
            } else {
                Text("This one has several parts. Answer it in the terminal or on your desktop.")
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
            }
        }
        .padding(12)
        .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.color("border"), lineWidth: 1))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-ask")
    }
}
