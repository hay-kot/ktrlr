import KtrlrCore
import SwiftUI

/// Which view of a session is on screen.
enum SessionView: Hashable {
    case chat
    case terminal(Int)
}

/// A session: Chat and Terminal are two views of it. With no choice made, the session's own default view opens: Chat when its agent
/// runs the conversation, Terminal otherwise. The terminal attaches only while it is the view on screen.
struct SessionScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    let id: String
    @State private var choice: SessionView?
    @State private var chat = ChatStore()
    @State private var lifecycle = SessionLifecycle()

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
        .background(theme.color("background"))
        .navigationTitle(session?.name ?? "Session")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.hidden, for: .tabBar)
        .toolbar {
            if isChat && chat.view?.inChatView == true {
                ToolbarItem(placement: .topBarTrailing) { ChatTextSizeMenu() }
            }
            if let session, !sessionActions(session: session).isEmpty {
                ToolbarItem(placement: .topBarTrailing) { actionsMenu(session) }
            }
        }
        .sessionLifecycle(lifecycle)
        .task(id: store.isLive) {
            chat.attach(session: id, hub: store)
            if store.isLive { await chat.open() }
        }
        .onAppear {
            nav.sessionAppeared(id)
            lifecycle.onRecycled = { _ in dismiss() }
        }
        .onDisappear {
            nav.sessionDisappeared(id)
            chat.close()
        }
    }

    private func actionsMenu(_ session: Session) -> some View {
        Menu {
            SessionActionButtons(session: session, lifecycle: lifecycle)
        } label: {
            if lifecycle.busy.contains(session.id) {
                ProgressView()
            } else {
                Image(systemName: "ellipsis.circle")
            }
        }
        .accessibilityLabel("Session actions")
        .accessibilityIdentifier("session-actions")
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
            return session.terminals.isEmpty ? .chat : .terminal(0)
        }
    }

    @ViewBuilder
    private func screen(_ session: Session) -> some View {
        let shown = effective(session)
        if shown != nil, session.state == "stopped", chat.view?.inChatView != true {
            stopped(session)
        } else {
            views(session, shown: shown)
        }
    }

    /// A stopped session has no terminal to show. A stopped chat still shows its conversation, with Start in the menu.
    private func stopped(_ session: Session) -> some View {
        ContentUnavailableView {
            Label("Stopped", systemImage: "stop.circle")
        } description: {
            Text("Its agent and shells are not running. The checkout is as it was.")
        } actions: {
            if sessionActions(session: session).contains(.start) {
                Button("Start session") { lifecycle.choose(.start, for: session, store: store) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!store.canWrite || lifecycle.busy.contains(session.id))
                    .accessibilityIdentifier("session-start")
            }
        }
    }

    @ViewBuilder
    private func views(_ session: Session, shown: SessionView?) -> some View {
        VStack(spacing: 0) {
            ViewChips(terminals: session.terminals, chatEnabled: chat.view?.inChatView == true, shown: shown) { choice = $0 }
            switch shown {
            case .chat:
                ChatScreen(chat: chat) { choice = nil }
            case .terminal(let index) where session.terminals.indices.contains(index):
                let terminal = session.terminals[index]
                TerminalScreen(
                    open: { cols, rows, palette, listener in
                        try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, palette: palette, listener: listener)
                    }, hubLive: store.isLive
                )
                .id(terminal.address)
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    SessionNeedsDock(session: session.id)
                        .padding(.horizontal, 12)
                        .padding(.bottom, 8)
                }
            case .terminal, nil:
                if shown == nil {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ContentUnavailableView("No terminal", systemImage: "terminal", description: Text(noTerminalReason(session)))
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

/// The views of a session that work now: Chat only while its agent runs the conversation, and one per terminal.
func availableViews(terminals: [SessionTerminal], chatEnabled: Bool) -> [SessionView] {
    (chatEnabled ? [SessionView.chat] : []) + terminals.indices.map { SessionView.terminal($0) }
}

/// The chip row, shown only when there is a choice. A single view gets no row, and neither does a session whose default view is
/// still being read (`shown` is nil): the spinner fills the screen then, so the row appears once with the content and never
/// flashes in and out.
struct ViewChips: View {
    @Environment(\.theme) private var theme
    let terminals: [SessionTerminal]
    let chatEnabled: Bool
    let shown: SessionView?
    let choose: (SessionView) -> Void

    static func isVisible(terminals: [SessionTerminal], chatEnabled: Bool, shown: SessionView?) -> Bool {
        shown != nil && availableViews(terminals: terminals, chatEnabled: chatEnabled).count > 1
    }

    @ViewBuilder
    var body: some View {
        if Self.isVisible(terminals: terminals, chatEnabled: chatEnabled, shown: shown) {
            row
        }
    }

    private var row: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(availableViews(terminals: terminals, chatEnabled: chatEnabled), id: \.self) { view in
                    switch view {
                    case .chat:
                        chip("Chat", symbol: "bubble.left", selected: shown == .chat, id: "view-chat") { choose(.chat) }
                    case .terminal(let index):
                        let terminal = terminals[index]
                        chip(terminals.count > 1 ? terminal.name : "Terminal", symbol: "terminal", selected: shown == view, id: "view-terminal-\(terminal.name)") { choose(view) }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    private func chip(_ title: String, symbol: String, selected: Bool, id: String, action: @escaping () -> Void) -> some View {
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
        .accessibilityIdentifier(id)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
