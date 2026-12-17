import KtrlrCore
import SwiftUI

/// Under a message the agent never got: why, and the two things to do about it. The buttons fade while one is on its way and keep their
/// place.
struct NotSentRow: View {
    @Environment(\.theme) private var theme
    let id: String
    let notSent: NotSent
    let enabled: Bool
    let sendAgain: () -> Void
    let dismiss: () -> Void

    var body: some View {
        VStack(alignment: .trailing, spacing: 0) {
            VStack(alignment: .trailing, spacing: 2) {
                Text("Not sent: \(notSent.reason)").foregroundStyle(theme.color("danger"))
                if let hint = notSent.hint {
                    Text(hint).foregroundStyle(theme.color("muted"))
                }
            }
            .multilineTextAlignment(.trailing)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("chat-not-sent-\(id)")
            HStack(spacing: 4) {
                button("Dismiss", color: "muted", action: dismiss).accessibilityIdentifier("chat-dismiss-\(id)")
                button("Send again", color: "accent", action: sendAgain).accessibilityIdentifier("chat-send-again-\(id)")
            }
            // The words of the last button end where the bubble ends.
            .padding(.trailing, -12)
        }
        .font(.footnote)
    }

    private func button(_ title: String, color: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .fontWeight(.medium)
                .foregroundStyle(theme.color(color))
                .padding(.horizontal, 12)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.5)
    }
}
