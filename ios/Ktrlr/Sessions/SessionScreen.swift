import KtrlrCore
import SwiftUI

/// A session. Chat comes with its own slice, so for now the Terminal view is the whole screen and Chat shows as a disabled chip.
struct SessionScreen: View {
    @Environment(HubStore.self) private var store
    let id: String
    @State private var terminalIndex = 0

    private var session: Session? {
        store.snapshot.sessions.first { $0.id == id }
    }

    var body: some View {
        Group {
            if let session {
                screen(session)
            } else {
                ContentUnavailableView("This session ended", systemImage: "terminal")
            }
        }
        .background(Theme.hive.color("background"))
        .navigationTitle(session?.name ?? "Session")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
    }

    @ViewBuilder
    private func screen(_ session: Session) -> some View {
        VStack(spacing: 0) {
            ViewChips(terminals: session.terminals, selection: $terminalIndex)
            if session.terminals.indices.contains(terminalIndex) {
                let terminal = session.terminals[terminalIndex]
                TerminalScreen { cols, rows, listener in
                    try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, listener: listener)
                }
                .id(terminal.address)
            } else {
                ContentUnavailableView("No terminal", systemImage: "terminal", description: Text(noTerminalReason(session)))
                    .environment(\.colorScheme, .dark)
            }
        }
    }

    private func noTerminalReason(_ session: Session) -> String {
        switch session.state {
        case "stopped": "This session is stopped."
        case "creating": "This session is still being created."
        case "failed": "This session failed to start."
        default: "This session has no terminal."
        }
    }
}

/// The views a session has. Chat is not built yet and shows disabled; a session with several terminals gets one chip each.
struct ViewChips: View {
    let terminals: [SessionTerminal]
    @Binding var selection: Int

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                chip("Chat", symbol: "bubble.left", selected: false, enabled: false)
                ForEach(Array(terminals.enumerated()), id: \.offset) { index, terminal in
                    Button {
                        selection = index
                    } label: {
                        chipLabel(terminals.count > 1 ? terminal.name : "Terminal", symbol: "terminal", selected: selection == index)
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("view-terminal-\(terminal.name)")
                    .accessibilityAddTraits(selection == index ? .isSelected : [])
                }
                if terminals.isEmpty {
                    chip("Terminal", symbol: "terminal", selected: false, enabled: false)
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    private func chip(_ title: String, symbol: String, selected: Bool, enabled: Bool) -> some View {
        Button {} label: {
            chipLabel(title, symbol: symbol, selected: selected)
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.4)
        .accessibilityHint(enabled ? "" : "Not available yet")
        .accessibilityIdentifier("view-\(title.lowercased())")
    }

    private func chipLabel(_ title: String, symbol: String, selected: Bool) -> some View {
        let theme = Theme.hive
        return Label(title, systemImage: symbol)
            .font(.subheadline.weight(.medium))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .foregroundStyle(selected ? theme.color("accent_foreground") : theme.color("foreground"))
            .background(selected ? theme.color("accent") : theme.color("raised"), in: Capsule())
    }
}
