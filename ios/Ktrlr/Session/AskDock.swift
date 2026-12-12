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
                VStack(spacing: 8) {
                    ForEach(Array(ask.options.enumerated()), id: \.offset) { index, option in
                        Button {
                            pick(option)
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(option.label).font(.subheadline.weight(.medium))
                                if let detail = option.detail, !detail.isEmpty {
                                    Text(detail).font(.caption).foregroundStyle(theme.color("muted")).multilineTextAlignment(.leading)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .frame(minHeight: 44)
                            .padding(.horizontal, 12)
                            .foregroundStyle(primary(option, index) ? theme.color("accent_foreground") : theme.color("foreground"))
                            .background(primary(option, index) ? theme.color("accent") : theme.color("raised"), in: RoundedRectangle(cornerRadius: 10))
                        }
                        .buttonStyle(.plain)
                        .disabled(!enabled || answering || option.answer == nil)
                        .opacity(enabled ? 1 : 0.45)
                        .accessibilityIdentifier("chat-ask-option-\(index + 1)")
                    }
                }
            } else {
                Text("This one has several parts. Answer it in the terminal or on your desktop.")
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
            }
        }
        .padding(12)
        .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).stroke(theme.color("blocked").opacity(0.6), lineWidth: 1))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-ask")
    }

    /// Allow, and the first choice of a question, are the filled button.
    private func primary(_ option: NeedsYouOption, _ index: Int) -> Bool {
        ask.source == .permission ? index == 0 : false
    }
}
