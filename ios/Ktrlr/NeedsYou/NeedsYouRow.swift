import KtrlrCore
import SwiftUI

/// One item: who asks, the question, and a button for each option the phone can answer. Options it cannot answer are listed as
/// words, with a way to open the session or terminal that holds them.
struct NeedsYouRow: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let item: NeedsYouItem

    private var state: AnswerState? { store.answerStates[item.id] }
    private var unanswerable: [NeedsYouOption] { item.source == .ask ? [] : item.options.filter { $0.answer == nil } }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            Text(item.question)
                .font(.body)
                .foregroundStyle(theme.color("foreground"))
                .fixedSize(horizontal: false, vertical: true)
            store.questionOptions(for: item, idStem: "needs-option-\(item.id)")
            if !unanswerable.isEmpty {
                Text(unanswerable.map(\.label).joined(separator: " \u{00b7} "))
                    .font(.caption)
                    .foregroundStyle(theme.color("muted"))
            }
            footer
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("needs-you-\(item.title)")
    }

    private var header: some View {
        QuestionHeader(title: item.title, tag: item.source == .ask ? item.header : nil, place: item.repo, atMs: item.atMs)
    }

    @ViewBuilder
    private var footer: some View {
        QuestionStatus(state: state)
        if state == nil || isSending { openLink }
    }

    private var isSending: Bool {
        if case .sending = state { true } else { false }
    }

    @ViewBuilder
    private var openLink: some View {
        switch QuestionPlace(item) {
        case .session(let session) where session.terminal == nil:
            NavigationLink(value: session) { openLabel("Open session", systemImage: "arrow.up.right.square") }
                .disabled(!store.canWrite)
        case .session(let session):
            terminalLink(session)
        case .looseTerminal(let terminal):
            terminalLink(terminal)
        case nil:
            if item.source == .pluginApproval {
                Text("Answer it in the desktop app.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func terminalLink(_ place: some Hashable) -> some View {
        NavigationLink(value: place) { openLabel("Open terminal", systemImage: "terminal") }
            .disabled(!store.canWrite)
            .accessibilityIdentifier("needs-open-terminal-\(item.id)")
    }

    private func openLabel(_ title: String, systemImage: String) -> some View {
        Label(title, systemImage: systemImage)
            .font(.subheadline)
            .foregroundStyle(theme.color("muted"))
            .frame(minHeight: 44, alignment: .leading)
    }
}
