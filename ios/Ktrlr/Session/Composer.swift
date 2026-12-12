import SwiftUI

/// The message box. It stays in place when the hub is away or a send is on its way: it fades and cannot be used, so nothing moves.
struct Composer: View {
    @Environment(\.theme) private var theme
    @Binding var text: String
    let enabled: Bool
    let sending: Bool
    let agent: String
    let model: String?
    let send: () -> Void
    @FocusState private var focused: Bool

    private var canSend: Bool {
        enabled && !sending && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .bottom, spacing: 8) {
                TextField(enabled ? "Message" : "Offline", text: $text, axis: .vertical)
                    .lineLimit(1...5)
                    .focused($focused)
                    .disabled(!enabled)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(theme.color("input"), in: RoundedRectangle(cornerRadius: 18))
                    .submitLabel(.return)
                    .accessibilityIdentifier("chat-composer")
                Button(action: send) {
                    Image(systemName: sending ? "ellipsis.circle.fill" : "arrow.up.circle.fill")
                        .font(.system(size: 34))
                        .foregroundStyle(canSend ? theme.color("accent") : theme.color("dim"))
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .disabled(!canSend)
                .accessibilityLabel("Send")
                .accessibilityIdentifier("chat-send")
            }
            if !agent.isEmpty {
                Text([agent, model].compactMap { $0 }.joined(separator: " \u{00b7} "))
                    .font(.caption2)
                    .foregroundStyle(theme.color("dim"))
                    .padding(.leading, 12)
            }
        }
        .opacity(enabled ? 1 : 0.55)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }
}
