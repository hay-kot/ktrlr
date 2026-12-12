import SwiftUI

/// A text box for a whole line, typed with the system keyboard: input methods, dictation and a real cursor work here, which the
/// terminal's own input cannot offer. Autocorrect is off unless the person turns it on, since the text goes to a shell.
struct ComposeSheet: View {
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    @AppStorage("terminal.compose.enter") private var pressEnter = true
    @AppStorage("terminal.compose.autocorrect") private var autocorrect = false
    @State private var text = ""
    @FocusState private var focused: Bool
    let send: (String, Bool) -> Void

    private var canSend: Bool { !ComposeSend.steps(for: text, enter: false).isEmpty }

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                TextEditor(text: $text)
                    .focused($focused)
                    .scrollContentBackground(.hidden)
                    .autocorrectionDisabled(!autocorrect)
                    .textInputAutocapitalization(autocorrect ? .sentences : .never)
                    .font(.system(.body, design: .monospaced))
                    .foregroundStyle(theme.color("foreground"))
                    .padding(.horizontal, 12)
                    .accessibilityIdentifier("compose-text")
                VStack(spacing: 0) {
                    Toggle("Press Enter after sending", isOn: $pressEnter)
                        .accessibilityIdentifier("compose-enter")
                    Divider().overlay(theme.color("panel_border")).padding(.vertical, 8)
                    Toggle("Autocorrect", isOn: $autocorrect)
                        .accessibilityIdentifier("compose-autocorrect")
                }
                .tint(theme.color("accent"))
                .foregroundStyle(theme.color("foreground"))
                .padding(16)
                .background(theme.color("raised"))
            }
            .background(theme.color("background"))
            .navigationTitle("Compose")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.accessibilityIdentifier("compose-cancel")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") {
                        send(text, pressEnter)
                        dismiss()
                    }
                    .disabled(!canSend)
                    .accessibilityIdentifier("compose-send")
                }
            }
        }
        .presentationDetents([.medium, .large])
        .tint(theme.color("accent"))
        .onAppear { focused = true }
    }
}
