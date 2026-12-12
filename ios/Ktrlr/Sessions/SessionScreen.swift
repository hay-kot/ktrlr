import KtrlrCore
import SwiftUI

/// Which view of a session is on screen.
enum SessionView: Equatable {
    case chat
    case terminal(Int)
}

/// A session: Chat and Terminal are two views of it. With no choice made, the session's own default view opens: Chat when its agent
/// runs the conversation, Terminal otherwise. The terminal attaches only while it is the view on screen.
struct SessionScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let id: String
    @State private var choice: SessionView?
    @State private var chat = ChatStore()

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
        .background(isChat ? theme.color("background") : Theme.hive.color("background"))
        .navigationTitle(session?.name ?? "Session")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarColorScheme(isChat ? nil : .dark, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
        .task(id: store.isLive) {
            chat.attach(session: id, hub: store)
            if store.isLive { await chat.open() }
        }
        .onAppear { nav.sessionAppeared(id) }
        .onDisappear {
            nav.sessionDisappeared(id)
            chat.close()
        }
    }

    private var isChat: Bool {
        guard let session else { return false }
        return effective(session) == .chat
    }

    /// The view on screen, or nil while the session's default is still being read.
    private func effective(_ session: Session) -> SessionView? {
        if let choice { return choice }
        switch chat.phase {
        case .idle where store.isLive, .loading:
            return nil
        case .ready where chat.view?.inChatView == true:
            return .chat
        default:
            return session.terminals.isEmpty || !store.terminalsSupported ? .chat : .terminal(0)
        }
    }

    @ViewBuilder
    private func screen(_ session: Session) -> some View {
        let shown = effective(session)
        VStack(spacing: 0) {
            ViewChips(terminals: session.terminals, chatEnabled: chat.view?.inChatView == true, terminalsEnabled: store.terminalsSupported, shown: shown) { choice = $0 }
            switch shown {
            case .chat:
                ChatScreen(chat: chat)
            case .terminal(let index) where session.terminals.indices.contains(index):
                let terminal = session.terminals[index]
                TerminalScreen { cols, rows, listener in
                    try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, listener: listener)
                }
                .id(terminal.address)
            case .terminal, nil:
                if shown == nil {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ContentUnavailableView("No terminal", systemImage: "terminal", description: Text(noTerminalReason(session)))
                        .environment(\.colorScheme, .dark)
                }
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

/// The views a session has: Chat when its agent runs the conversation, and one chip per terminal.
struct ViewChips: View {
    @Environment(\.theme) private var theme
    let terminals: [SessionTerminal]
    let chatEnabled: Bool
    /// False on an ssh hub until its terminals exist: the chips stay, faded, so nothing moves when they arrive.
    let terminalsEnabled: Bool
    let shown: SessionView?
    let choose: (SessionView) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                chip("Chat", symbol: "bubble.left", selected: shown == .chat, enabled: chatEnabled, id: "view-chat") { choose(.chat) }
                ForEach(Array(terminals.enumerated()), id: \.offset) { index, terminal in
                    chip(terminals.count > 1 ? terminal.name : "Terminal", symbol: "terminal", selected: shown == .terminal(index), enabled: terminalsEnabled, id: "view-terminal-\(terminal.name)") {
                        choose(.terminal(index))
                    }
                }
                if terminals.isEmpty {
                    chip("Terminal", symbol: "terminal", selected: false, enabled: false, id: "view-terminal") {}
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    private func chip(_ title: String, symbol: String, selected: Bool, enabled: Bool, id: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: symbol)
                .font(.subheadline.weight(.medium))
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .frame(minHeight: 44)
                .foregroundStyle(selected ? theme.color("accent_foreground") : theme.color("foreground"))
                .background(selected ? theme.color("accent") : theme.color("raised"), in: Capsule())
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.4)
        .accessibilityHint(enabled ? "" : "Not available for this session")
        .accessibilityIdentifier(id)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
