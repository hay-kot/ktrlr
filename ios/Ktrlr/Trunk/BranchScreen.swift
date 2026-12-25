import KtrlrCore
import SwiftUI

/// One part of a session, a chat or a terminal, under its branch header. With no part asked for, the one used last opens, then the
/// session's last-active agent (`openingPart` in the core). The conversation and the terminal attach only while they are on screen.
struct BranchScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(TrunkMemory.self) private var memory
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let ref: SessionRef
    /// The part on screen once there is one: what the person picked, else what opened by default. It stays until it is gone, so a change
    /// of which agent was active last does not move the screen under the person.
    @State private var current: String?
    /// The part the person came for, until it is on screen: from then on `current` holds it.
    @State private var asked: String?
    @State private var isOpen = false
    @State private var drag: CGFloat = 0
    @State private var goesForward = true
    @State private var chat = ChatStore()
    /// What the person typed and did not send, by agent: another part on screen must not lose it.
    @State private var drafts: [String: String] = [:]
    @State private var lifecycle = SessionLifecycle()
    @State private var dockHeight: CGFloat = 0

    init(ref: SessionRef) {
        self.ref = ref
        _asked = State(initialValue: ref.part)
    }

    private var session: Session? {
        store.snapshot.sessions.first { $0.id == ref.id }
    }

    private func parts(_ session: Session) -> [TreePart] {
        sessionParts(session: session, needsYou: store.needsYou)
    }

    /// The part on screen: the current one while the session has it, else the one it opens on.
    private func shown(_ session: Session) -> TreePart? {
        let parts = parts(session)
        if let current, let part = parts.first(where: { $0.id == current }) { return part }
        let opening = openingPart(session: session, asked: asked, last: memory.lastPart(of: session.id))
        return parts.first { $0.id == opening }
    }

    /// The part to keep as the current one. A row that lists no agents yet (a cached copy) opens on a terminal and must not hold it
    /// once the live row names the last-active agent.
    private var latchable: String? {
        guard let session, !session.agents.isEmpty else { return nil }
        return shown(session)?.id
    }

    private var chatAgentOnScreen: String? {
        guard let session, case .chat(let agent)? = shown(session)?.target else { return nil }
        return agent
    }

    var body: some View {
        VStack(spacing: 0) {
            if let session {
                let shown = shown(session)
                let needs = partNeeds(items: store.needsYou, session: session, shown: shown?.id)
                // Over the page: a terminal that slides up for a question lies under the header, and its touches would go there.
                header(session, shown: shown).zIndex(1)
                ZStack(alignment: .top) {
                    content(session, shown: shown, needs: needs.here)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .offset(x: drag)
                        .id(shown?.id)
                        .transition(reduceMotion ? .opacity : .push(from: goesForward ? .trailing : .leading))
                        .accessibilityHidden(isOpen)
                        .allowsHitTesting(lifecycle.renaming == nil)
                    if isOpen { branch(session, shown: shown) }
                }
                .clipped()
            } else {
                BranchHeader(title: "Session", spoken: "Session") { EmptyView() }
                ContentUnavailableView("This session ended", systemImage: "terminal")
                    .frame(maxHeight: .infinity)
            }
        }
        .background(theme.color("background"))
        .navigationTitle(session?.name ?? "Session")
        .noNavigationBar()
        .sessionLifecycle(lifecycle)
        .onChange(of: Asked(part: ref.part, turn: nav.opened)) { _, asks in
            guard let part = asks.part else { return }
            show(asked: part)
        }
        .onChange(of: latchable, initial: true) { _, part in
            guard let part else { return }
            current = part
            asked = nil
            memory.setLastPart(part, of: ref.id)
        }
        .task(id: ChatTarget(agent: chatAgentOnScreen, live: store.isLive)) {
            guard let agent = chatAgentOnScreen else {
                chat.close()
                return
            }
            chat.attach(session: ref.id, agent: agent, hub: store)
            if store.isLive { await chat.open() }
        }
        .onAppear {
            nav.sessionAppeared(ref.id)
            lifecycle.onRecycled = { _ in dismiss() }
            lifecycle.onAdded = { _, part in show(asked: part) }
        }
        .onDisappear {
            nav.sessionDisappeared(ref.id)
            chat.close()
        }
    }

    /// Opens the part a question names, as the banner does for a question of this session.
    private func show(asked part: String?) {
        asked = part
        current = nil
        isOpen = false
    }

    private func choose(_ part: String) {
        current = part
        asked = nil
        memory.setLastPart(part, of: ref.id)
        isOpen = false
    }

    /// The questions this screen does not show: those of other sessions and terminals, and of this session's other parts.
    private func waiting(_ session: Session, shown: TreePart?) -> WaitingRule {
        WaitingRule(items: store.needsYou, session: session.id) { item in
            item.session == session.id && partNeeds(items: [item], session: session, shown: shown?.id).elsewhere == nil
        }
    }

    private func header(_ session: Session, shown: TreePart?) -> some View {
        let waiting = waiting(session, shown: shown)
        let parts = parts(session)
        let index = parts.firstIndex { $0.id == shown?.id }
        return BranchHeader(
            program: shown?.program, title: shown?.name ?? session.name, detail: shown == nil ? nil : session.name,
            spoken: shown.flatMap { part in index.map { part.spoken(position: $0 + 1, of: parts.count, session: session.name) } } ?? session.name,
            isOpen: Binding(get: { isOpen }, set: setOpen),
            waiting: waiting.count,
            showWaiting: { nav.follow(waiting.target) { show(asked: $0) } },
            offset: drag,
            swipe: HeaderSwipe(
                moved: { x in
                    guard !reduceMotion, !isOpen else { return }
                    // Past the first and the last part the row gives a little and goes no further.
                    drag = neighbour(x < 0 ? 1 : -1, of: index, in: parts) == nil ? x / 5 : x
                },
                ended: { x in settle(x, from: index, in: parts) },
                step: { move($0, from: index, in: parts) }),
            renaming: renamesInHeader(session, shown: shown) ? lifecycle : nil
        ) {
            actionsMenu(session, shown: shown)
        }
    }

    /// The header names the session while the branch is open, whose parts are renamed in their own rows, and else the part on screen.
    private func renamesInHeader(_ session: Session, shown: TreePart?) -> Bool {
        switch lifecycle.renaming {
        case .session(session.id): true
        case .part(_, let part): !isOpen && part == shown?.id
        default: false
        }
    }

    private func setOpen(_ open: Bool) {
        withFold { isOpen = open }
    }

    private func neighbour(_ step: Int, of index: Int?, in parts: [TreePart]) -> String? {
        guard let index, parts.indices.contains(index + step) else { return nil }
        return parts[index + step].id
    }

    private func settle(_ x: CGFloat, from index: Int?, in parts: [TreePart]) {
        if abs(x) > 80, !isOpen {
            move(x < 0 ? 1 : -1, from: index, in: parts)
        } else {
            withAnimation(.snappy) { drag = 0 }
        }
    }

    private func move(_ step: Int, from index: Int?, in parts: [TreePart]) {
        let part = neighbour(step, of: index, in: parts)
        goesForward = step > 0
        // One turn later: the part that leaves goes the way its last drawing said, so it has to be drawn with the new direction first.
        Task {
            withAnimation(.snappy) {
                drag = 0
                if let part { choose(part) }
            }
        }
    }

    private func branch(_ session: Session, shown: TreePart?) -> some View {
        ZStack(alignment: .top) {
            Button { setOpen(false) } label: { theme.color("scrim").contentShape(Rectangle()) }
                .buttonStyle(.plain)
                .accessibilityLabel("Close the branch")
                .accessibilityIdentifier("branch-close")
            BranchPanel(session: session, parts: parts(session), shown: shown?.id, machine: devices.label(of: session.machine), place: sessionPlace(snapshot: store.snapshot, session: session), lifecycle: lifecycle, choose: choose)
        }
        .transition(.opacity)
    }

    private func actionsMenu(_ session: Session, shown: TreePart?) -> some View {
        let showsText = chatAgentOnScreen != nil && chat.view?.inChatView == true
        let isEmpty = sessionActions(session: session).isEmpty && !showsText && shown == nil
        return Menu {
            if showsText { ChatTextSizeMenu() }
            if let shown {
                Section(shown.name) { PartActionButtons(session: session, part: shown, lifecycle: lifecycle) }
            }
            Section(session.name) {
                AddPartButton(session: session, lifecycle: lifecycle)
                SessionActionButtons(session: session, lifecycle: lifecycle)
            }
        } label: {
            Group {
                if lifecycle.isBusy(session) {
                    ProgressView()
                } else {
                    Image(systemName: "ellipsis").foregroundStyle(theme.color("muted"))
                }
            }
            .frame(width: 48, height: 48)
            .contentShape(Rectangle())
        }
        .accessibilityLabel("Session actions")
        .accessibilityIdentifier("session-actions")
        // The dots keep their place, so the arrow beside them does not move.
        .opacity(isEmpty ? 0 : 1)
        .disabled(isEmpty)
        .accessibilityHidden(isEmpty)
    }

    @ViewBuilder
    private func content(_ session: Session, shown: TreePart?, needs: [NeedsYouItem]) -> some View {
        switch shown?.target {
        case .chat(let agent):
            ChatScreen(chat: chat, needs: needs, draft: Binding(get: { drafts[agent] ?? "" }, set: { drafts[agent] = $0 }))
        // No check of the session's state: a terminal that a stopped session still lists outlived the stop.
        case .terminal(let address):
            // The dock lies over the terminal and takes no rows from it: with fewer rows an agent cuts its menu short, and the options that
            // are gone cannot be answered. The terminal slides up instead. A question with nothing to tap would only cover itself.
            ComposingTerminal(covered: dockHeight) { cols, rows, palette, listener in
                try await store.openTerminal(address: address, cols: cols, rows: rows, palette: palette, listener: listener)
            }
            .id(address)
            .overlay(alignment: .bottom) {
                VStack(spacing: 0) {
                    let asks = store.docked(needs, over: address)
                    if !asks.isEmpty { needsDock(asks).padding(.top, 8) }
                }
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { dockHeight = $0 }
            }
            .rechecksQuestion(of: address, waits: session.terminals.contains { $0.address == address && $0.status == "blocked" })
        case .stopped where session.state != "stopped":
            ContentUnavailableView("Stopped", systemImage: "stop.circle", description: Text("\(shown?.name ?? "This agent") is not running."))
                .safeAreaInset(edge: .bottom, spacing: 0) { needsDock(needs) }
        case .stopped, nil:
            if session.state == "stopped" {
                stopped(session)
            } else {
                ContentUnavailableView("No terminal", systemImage: "terminal", description: Text(noTerminalReason(session)))
                    .safeAreaInset(edge: .bottom, spacing: 0) { needsDock(needs) }
            }
        }
    }

    private func needsDock(_ needs: [NeedsYouItem]) -> some View {
        SessionNeedsDock(items: needs)
            .padding(.horizontal, 12)
            .padding(.bottom, 8)
    }

    /// A stopped session mostly has no terminal to show. A stopped chat still shows its conversation, with Start in the menu.
    private func stopped(_ session: Session) -> some View {
        ContentUnavailableView {
            Label("Stopped", systemImage: "stop.circle")
        } description: {
            Text("Its agent and shells are not running. The checkout is as it was.")
        } actions: {
            if sessionActions(session: session).contains(.start) {
                Button("Start session") { lifecycle.choose(.start, for: session, store: store) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!store.canWrite || lifecycle.isBusy(session))
                    .accessibilityIdentifier("session-start")
            }
        }
    }

    private func noTerminalReason(_ session: Session) -> String {
        switch session.state {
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

/// Follows what a blocked terminal asks while it is on screen and the app is in front: the person can also answer in it, or on another
/// device, and the hub hears nothing of the next question.
private struct QuestionRecheck: ViewModifier {
    private struct Followed: Equatable {
        var terminal: String
        var waits: Bool
    }

    @Environment(HubStore.self) private var store
    @Environment(\.scenePhase) private var scenePhase
    let terminal: String
    let waits: Bool

    func body(content: Content) -> some View {
        let followed = Followed(terminal: terminal, waits: waits && store.isLive && scenePhase == .active)
        content.task(id: followed) {
            guard followed.waits else { return }
            while !Task.isCancelled {
                await store.recheckQuestion(terminal: terminal)
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }
}

private extension View {
    func rechecksQuestion(of terminal: String, waits: Bool) -> some View { modifier(QuestionRecheck(terminal: terminal, waits: waits)) }
}

private struct Asked: Equatable {
    var part: String?
    var turn: Int
}

/// A terminal that no session owns, under the same row.
struct LooseTerminalScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    let terminal: LooseTerminalRef
    @State private var lifecycle = SessionLifecycle()

    /// Its row in the tree; nil once it ended.
    private var row: TreeLoose? {
        trunk(snapshot: store.snapshot, query: "").flatMap(\.machines).flatMap(\.loose).first { $0.terminal.address == terminal.address }
    }

    var body: some View {
        let machine = devices.label(of: terminal.machine)
        let row = row
        let name = row.map { lifecycle.name(of: $0.target, $0.name) } ?? terminal.name
        VStack(spacing: 0) {
            let waiting = WaitingRule(items: store.needsYou) { $0.session == nil && $0.terminal == terminal.address }
            BranchHeader(
                program: "terminal", title: name, detail: machine, spoken: "\(name), terminal on \(machine)", waiting: waiting.count, showWaiting: { nav.follow(waiting.target) },
                renaming: lifecycle.renaming == nil ? nil : lifecycle
            ) {
                if let row {
                    Menu { LooseActionButtons(row: row, lifecycle: lifecycle) } label: {
                        Image(systemName: "ellipsis")
                            .foregroundStyle(theme.color("muted"))
                            .frame(width: 48, height: 48)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel("Terminal actions")
                    .accessibilityIdentifier("terminal-actions")
                }
            }
            ComposingTerminal { cols, rows, palette, listener in
                try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, palette: palette, listener: listener)
            }
            .allowsHitTesting(lifecycle.renaming == nil)
            .rechecksQuestion(of: terminal.address, waits: store.snapshot.looseTerminals.contains { $0.address == terminal.address && $0.status == "blocked" })
        }
        .background(theme.color("background"))
        .navigationTitle(name)
        .noNavigationBar()
        .sessionLifecycle(lifecycle)
        .onAppear {
            lifecycle.onClosed = { _ in dismiss() }
            nav.terminalAppeared(terminal.address)
        }
        .onDisappear {
            nav.terminalDisappeared(terminal.address)
            // The hub sends no event for a plain terminal, so one whose shell ended here would stay in the tree.
            Task { await store.refresh() }
        }
    }
}
