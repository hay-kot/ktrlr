import KtrlrCore
import SwiftUI

/// Which view of a session is on screen.
enum SessionView: Hashable {
    /// The conversation of the agent with this name.
    case chat(String)
    /// The terminal at this index of the session's terminals.
    case terminal(Int)
}

/// A session holds peer agents: each one in the conversation view is a Chat, and each terminal is a Terminal, as chips of one row. With no
/// choice made, the view of the session's last-active agent opens (`defaultAgent` in the core): its chat when it runs in the conversation
/// view, its own terminal otherwise. The conversation and the terminal attach only while they are the view on screen.
struct SessionScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    let ref: SessionRef
    /// The view on screen once there is one: what the person picked, else what opened by default. It stays until it is gone, so a change
    /// of which agent was active last does not move the screen under the person.
    @State private var current: SessionView?
    /// The terminal the person came for, until it is on screen: from then on `current` holds it.
    @State private var asked: String?
    @State private var chat = ChatStore()
    @State private var lifecycle = SessionLifecycle()

    init(ref: SessionRef) {
        self.ref = ref
        _asked = State(initialValue: ref.terminal)
    }

    private var id: String { ref.id }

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
            if chatAgentOnScreen != nil && chat.view?.inChatView == true {
                ToolbarItem(placement: .topBarTrailing) { ChatTextSizeMenu() }
            }
            if let session, !sessionActions(session: session).isEmpty {
                ToolbarItem(placement: .topBarTrailing) { actionsMenu(session) }
            }
        }
        .sessionLifecycle(lifecycle)
        .onChange(of: ref.terminal) { _, terminal in
            guard let terminal else { return }
            asked = terminal
            current = nil
        }
        .onChange(of: latchable, initial: true) { _, view in
            current = view
            if view != nil { asked = nil }
        }
        .task(id: ChatTarget(agent: chatAgentOnScreen, live: store.isLive)) {
            guard let agent = chatAgentOnScreen else {
                chat.close()
                return
            }
            chat.attach(session: id, agent: agent, hub: store)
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

    /// The view to keep as the current one. A row that lists no agents yet (a cached copy) opens on a terminal and must not hold it
    /// once the live row names the last-active agent.
    private var latchable: SessionView? {
        guard let session, !session.agents.isEmpty else { return nil }
        return effective(session)
    }

    /// The agent whose conversation is on screen.
    private var chatAgentOnScreen: String? {
        guard let session, case .chat(let agent)? = effective(session) else { return nil }
        return agent
    }

    /// The view on screen: the current one while it still exists, else the session's default. Nil when the session has no agent to show
    /// and no terminal.
    private func effective(_ session: Session) -> SessionView? {
        let views = availableViews(terminals: session.terminals, chatAgents: chatAgents(session.agents))
        if let current, views.contains(current) { return current }
        return openingView(terminals: session.terminals, agents: session.agents, asked: asked)
    }

    @ViewBuilder
    private func screen(_ session: Session) -> some View {
        let shown = effective(session)
        if session.state == "stopped", !isChat(shown) {
            stopped(session)
        } else {
            views(session, shown: shown)
        }
    }

    private func isChat(_ view: SessionView?) -> Bool {
        if case .chat? = view { true } else { false }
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
            ViewChips(terminals: session.terminals, chatAgents: chatAgents(session.agents), shown: shown) { current = $0 }
            switch shown {
            case .chat(let agent):
                ChatScreen(chat: chat) { current = nil }
                    .id(agent)
            case .terminal(let index) where session.terminals.indices.contains(index):
                let terminal = session.terminals[index]
                ComposingTerminal { cols, rows, palette, listener in
                    try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, palette: palette, listener: listener)
                }
                .id(terminal.address)
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    SessionNeedsDock(session: session.id)
                        .padding(.horizontal, 12)
                        .padding(.bottom, 8)
                }
            case .terminal, nil:
                ContentUnavailableView("No terminal", systemImage: "terminal", description: Text(noTerminalReason(session)))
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

/// What the conversation task is keyed by: it restarts when the agent on screen changes or the link goes or comes.
private struct ChatTarget: Equatable {
    var agent: String?
    var live: Bool
}

/// The agents that run in the conversation view and are not closed, oldest first: each one is a Chat chip.
func chatAgents(_ agents: [SessionAgent]) -> [String] {
    agents.filter { $0.view == "conversation" && $0.state != "closed" }.map(\.name)
}

/// The views of a session that work now: one Chat per agent in the conversation view, and one per terminal.
func availableViews(terminals: [SessionTerminal], chatAgents: [String]) -> [SessionView] {
    chatAgents.map { SessionView.chat($0) } + terminals.indices.map { SessionView.terminal($0) }
}

/// The view that opens when nothing was picked: the last-active agent's chat when it runs in the conversation view, else its own terminal.
/// A session whose agents show no terminal opens on its first one.
func defaultView(terminals: [SessionTerminal], agents: [SessionAgent]) -> SessionView? {
    if let name = defaultAgent(agents: agents), let agent = agents.first(where: { $0.name == name }) {
        if agent.view == "conversation" { return .chat(name) }
        if let address = agent.terminal, let index = terminals.firstIndex(where: { $0.address == address }) { return .terminal(index) }
    }
    return terminals.isEmpty ? nil : .terminal(0)
}

/// The view a session opens on: the terminal the person came for while the session has it, else the default one.
func openingView(terminals: [SessionTerminal], agents: [SessionAgent], asked: String?) -> SessionView? {
    if let asked, let index = terminals.firstIndex(where: { $0.address == asked }) { return .terminal(index) }
    return defaultView(terminals: terminals, agents: agents)
}

/// One chip of the row: with a single agent in the conversation view it says "Chat", with several each says its agent's name.
struct ViewChip: Equatable {
    let view: SessionView
    let title: String
    let id: String
}

func viewChips(terminals: [SessionTerminal], chatAgents: [String]) -> [ViewChip] {
    availableViews(terminals: terminals, chatAgents: chatAgents).map { view in
        switch view {
        case .chat(let agent):
            chatAgents.count > 1 ? ViewChip(view: view, title: agent, id: "view-chat-\(agent)") : ViewChip(view: view, title: "Chat", id: "view-chat")
        case .terminal(let index):
            ViewChip(view: view, title: terminals.count > 1 ? terminals[index].name : "Terminal", id: "view-terminal-\(terminals[index].name)")
        }
    }
}

/// The chip row, shown only when there is a choice. A single view gets no row, and neither does a session with no view to show
/// (`shown` is nil).
struct ViewChips: View {
    @Environment(\.theme) private var theme
    let terminals: [SessionTerminal]
    let chatAgents: [String]
    let shown: SessionView?
    let choose: (SessionView) -> Void

    static func isVisible(terminals: [SessionTerminal], chatAgents: [String], shown: SessionView?) -> Bool {
        shown != nil && availableViews(terminals: terminals, chatAgents: chatAgents).count > 1
    }

    @ViewBuilder
    var body: some View {
        if Self.isVisible(terminals: terminals, chatAgents: chatAgents, shown: shown) {
            row
        }
    }

    private var row: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(viewChips(terminals: terminals, chatAgents: chatAgents), id: \.view) { item in
                    chip(item.title, symbol: item.view.isChat ? "bubble.left" : "terminal", selected: shown == item.view, id: item.id) { choose(item.view) }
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

extension SessionView {
    var isChat: Bool {
        if case .chat = self { true } else { false }
    }
}
