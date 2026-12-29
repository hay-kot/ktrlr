import KtrlrCore
import SwiftUI

/// A session's conversation: the transcript with the live line at its end, the docked ask and the composer. The core pushes the whole
/// view after each change; this draws it and keeps the scroll at the bottom while the person has not scrolled up.
struct ChatScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let chat: ChatStore
    /// The questions docked here beside the chat's own.
    var needs: [NeedsYouItem] = []
    @Binding var draft: String

    var body: some View {
        Group {
            switch chat.phase {
            case .idle, .loading:
                ProgressView("Loading the conversation").frame(maxWidth: .infinity, maxHeight: .infinity)
                    .accessibilityIdentifier("chat-loading")
            case .failed(let message):
                ContentUnavailableView {
                    Label("Couldn't load the conversation", systemImage: "exclamationmark.bubble")
                } description: {
                    Text(message)
                } actions: {
                    Button("Try again") { Task { await chat.retry() } }
                        .disabled(!store.isLive)
                        .accessibilityIdentifier("chat-retry")
                }
            case .ready:
                if let view = chat.view {
                    if view.inChatView {
                        conversation(view)
                    } else {
                        ContentUnavailableView("\(view.agent.isEmpty ? "This agent" : view.agent) runs in its terminal", systemImage: "terminal", description: Text("Switch it to chat on your computer to read it here."))
                    }
                }
            }
        }
        .background(theme.color("background"))
    }

    private func conversation(_ view: ChatView) -> some View {
        VStack(spacing: 0) {
            Transcript(chat: chat, view: view)
                .modifier(ChatTextScale())
                .opacity(store.isLive ? 1 : 0.6)
                .safeAreaInset(edge: .bottom, spacing: 0) { dock(view) }
        }
    }

    /// As on the desktop: a command the terminal runs moves the agent there with it; any other goes into the draft with a space after,
    /// so what it takes follows and Send runs it.
    private func pick(_ command: ChatCommand) {
        guard command.kind == .terminal else {
            draft = commandDraft(command: command)
            return
        }
        Task {
            if await chat.runInTerminal(command.insert) { draft = "" }
        }
    }

    // Over the transcript, not under it: the turns scroll behind a soft fade, so the composer floats with no divider line.
    private func dock(_ view: ChatView) -> some View {
        VStack(spacing: 0) {
            VStack(spacing: 8) {
                SessionNeedsDock(items: needs)
                if let ask = view.ask, !chat.answered.contains(ask.request), chat.answering != ask.request {
                    FittedScroll {
                        AskDock(ask: ask, enabled: store.canWrite) { option in
                            Task { await chat.answer(ask, option: option) }
                        }
                    }
                }
                if store.canWrite, let menu = commandMenu(draft: draft, agent: view.agent, commands: view.commands) {
                    CommandMenuView(menu: menu, pick: pick)
                }
                if let problem = chat.problem ?? chat.tray.problem {
                    Text(problem)
                        .font(.footnote)
                        .foregroundStyle(theme.color("danger"))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("chat-problem")
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 8)
            Composer(
                text: $draft, enabled: store.canWrite, sending: chat.sending,
                working: view.turnRuns,
                stopping: chat.stopping, agent: view.agent,
                pickers: ComposerPickers(view: view), changing: chat.changing, tray: chat.tray,
                pickModel: { model, effort in Task { await chat.setModel(model, effort: effort) } },
                pickMode: { mode in Task { await chat.setMode(mode) } }
            ) {
                let text = draft
                Task {
                    // Only the sent text goes: what the person typed while it was on its way stays in the draft.
                    if await chat.send(text), draft.hasPrefix(text) { draft.removeFirst(text.count) }
                }
            } stop: {
                Task { await chat.stop() }
            }
            // The command menu above it gives way first when the keyboard leaves little room.
            .layoutPriority(1)
        }
        .background(alignment: .bottom) {
            LinearGradient(colors: [theme.color("background").opacity(0), theme.color("background")], startPoint: .top, endPoint: .bottom)
                .padding(.top, -16)
                .allowsHitTesting(false)
        }
    }
}

extension ChatView {
    /// A turn runs, so the live line shows.
    fileprivate var turnRuns: Bool {
        status == .working || status == .blocked || status == .starting
    }
}

extension ChatRow {
    fileprivate var id: String {
        switch self {
        case .turn(let turn): turn.id
        case .run(let run): run.id
        }
    }

    fileprivate var turns: [ChatTurn] {
        switch self {
        case .turn(let turn): [turn]
        case .run(let run): run.turns
        }
    }
}

extension ChatRun {
    /// The turns an open run shows and how many levels each sits under it. A call that another call made shows under that call while
    /// it is open. One that started subagents shows also while it is closed.
    func shown(_ isOpen: (String) -> Bool) -> [(turn: ChatTurn, depth: Int)] {
        let callers = Dictionary(turns.map { ($0.id, $0.nestedIn) }, uniquingKeysWith: { first, _ in first })
        return turns.compactMap { turn in
            var depth = 0
            var caller = turn.nestedIn
            // A caller that is not in the run cannot be opened here. No chain is longer than the run.
            while let id = caller, let above = callers[id], depth < turns.count {
                guard isOpen(id) else { return turn.tool?.kind == "agent" ? (turn, 0) : nil }
                depth += 1
                caller = above
            }
            return (turn, depth)
        }
    }
}

/// What the scroll tracks to follow the end: the turns, how much the last one has grown, and the live line under it.
private struct Tail: Equatable {
    var count: Int
    var size: Int
    var live: Bool
}

/// Where the transcript stands against its end.
struct ScrollEnd: Equatable {
    var nearBottom: Bool
    /// The height of the pane.
    var height: CGFloat
    var contentHeight: CGFloat
    /// The lowest point of the content in view. An overscroll bounce past the end does not count.
    var visibleEnd: CGFloat

    /// Whether the chat still follows its end. Only a move up ends that: an answer can grow by more than "near" in one update, when a
    /// large piece arrives or the app was held up. `opening` is growth the person asked for, which they want to read from its top.
    func follows(from old: ScrollEnd, following: Bool, opening: Bool) -> Bool {
        nearBottom || (following && !opening && visibleEnd >= old.visibleEnd)
    }
}

/// The rows and runs the person opened.
struct OpenRows {
    private var ids: Set<String> = []

    static func runKey(_ id: String) -> String { "run:\(id)" }

    func contains(_ id: String) -> Bool { ids.contains(id) }

    /// Opens or closes a row and says whether it is open now. A row that stands `alone` becomes the first of a run when the next call
    /// comes, and a run has its first call's id: what the person opened stays open then, and closing a call inside a run leaves the run.
    mutating func toggle(_ id: String, alone: Bool) -> Bool {
        let keys = alone ? [id, Self.runKey(id)] : [id]
        if ids.contains(id) {
            ids.subtract(keys)
            return false
        }
        ids.formUnion(keys)
        return true
    }
}

/// What the person does to the transcript's height. A class, so a tap in a row redraws nothing by itself.
@MainActor
final class TranscriptReader {
    /// The person opened a row or the rest of a long block, and the content has not grown by it yet.
    private(set) var opening = false
    /// The content grows over several frames, and each of them is still the opening.
    private var moving = false

    /// Opens what `change` opens, with the fold's motion.
    func open(_ change: () -> Void) {
        opening = true
        moving = foldMoves
        withFold(change) { [self] in
            guard moving else { return }
            moving = false
            opening = false
        }
    }

    /// The content has grown. Without motion that is the whole opening.
    func grew() {
        if !moving { opening = false }
    }
}

extension EnvironmentValues {
    @Entry var transcriptReader: TranscriptReader?
}

private struct Transcript: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let chat: ChatStore
    let view: ChatView
    @State private var expanded = OpenRows()
    @State private var atBottom = true
    /// From a tap on the jump button until the end is in view or a finger takes the list again.
    @State private var jumping = false
    @State private var reader = TranscriptReader()
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var unseen = 0
    @State private var seenCount = 0
    @State private var anchorAfterEarlier: String?
    @AppStorage(ChatTextSize.key) private var textStep = 0
    @State private var pinchBase: Int?

    private var tail: Tail {
        let last = view.rows.last?.turns.last
        return Tail(count: view.rows.reduce(0) { $0 + $1.turns.count }, size: (last?.text.count ?? 0) + (last?.tool?.output.count ?? 0) + (last?.tool?.diffs.count ?? 0), live: view.turnRuns)
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                // Not lazy: the core hands over a window of at most a few pages of turns, and a lazy stack with bottom anchoring and rows
                // of changing heights (an opened diff) kept SwiftUI laying out without end.
                VStack(alignment: .leading, spacing: ChatTextSize.turnSpacing) {
                    if view.earlier > 0 {
                        Button("Show \(min(Int(view.earlier), 60)) earlier") {
                            anchorAfterEarlier = view.rows.first?.id
                            chat.showEarlier()
                        }
                        .font(.footnote.weight(.medium))
                        .frame(maxWidth: .infinity, minHeight: 48)
                        .accessibilityIdentifier("chat-earlier")
                    }
                    ForEach(view.rows, id: \.id) { item in
                        row(item).id(item.id)
                    }
                    if view.turnRuns {
                        ActivityLine(view: view)
                    } else if view.rows.isEmpty {
                        ContentUnavailableView("No messages yet", systemImage: "bubble.left", description: Text("Send one to start. Use / for commands."))
                            .accessibilityIdentifier("chat-empty")
                    }
                    Color.clear.frame(height: 0).id("chat-bottom")
                }
                // The width is the pane's, whatever the rows ask for: a wide child (a code line) must not make the transcript pan sideways.
                .containerRelativeFrame(.horizontal) { width, _ in width - 24 }
                .padding(.horizontal, 12)
                .padding(.top, 8)
                .padding(.bottom, 4)
            }
            .environment(\.transcriptReader, reader)
            .scrollPosition($position)
            .scrollBounceBehavior(.basedOnSize)
            .defaultScrollAnchor(.bottom)
            .simultaneousGesture(
                MagnifyGesture()
                    .onChanged { value in
                        let base = pinchBase ?? textStep
                        pinchBase = base
                        textStep = ChatTextSize.step(from: base, magnification: value.magnification)
                    }
                    .onEnded { _ in pinchBase = nil }
            )
            .scrollDismissesKeyboard(.interactively)
            .onScrollGeometryChange(for: ScrollEnd.self) { geometry in
                let distance = ChatTextSize.distanceToEnd(contentHeight: geometry.contentSize.height, contentInsetBottom: geometry.contentInsets.bottom, visibleMaxY: geometry.visibleRect.maxY)
                // The dock is a bottom inset: its height counts, so a taller composer keeps the end in view like the keyboard does.
                return ScrollEnd(
                    nearBottom: distance < 80, height: geometry.containerSize.height - geometry.contentInsets.bottom, contentHeight: geometry.contentSize.height,
                    visibleEnd: min(geometry.visibleRect.maxY, geometry.contentSize.height + geometry.contentInsets.bottom))
            } action: { old, new in
                // The keyboard or a taller composer shrinks the pane: the end stays in view when it was.
                if old.height != new.height && atBottom {
                    proxy.scrollTo("chat-bottom", anchor: .bottom)
                    return
                }
                if new.nearBottom {
                    jumping = false
                    unseen = 0
                }
                atBottom = new.follows(from: old, following: atBottom, opening: reader.opening) || jumping
                if old.contentHeight != new.contentHeight { reader.grew() }
                if atBottom && !new.nearBottom && !jumping { proxy.scrollTo("chat-bottom", anchor: .bottom) }
            }
            .onScrollPhaseChange { _, phase in
                switch phase {
                case .tracking, .interacting: jumping = false
                // An answer that grows during the jump moves the end away from where the jump was going.
                case .idle where jumping: position.scrollTo(edge: .bottom)
                default: break
                }
            }
            .onChange(of: tail) { old, new in
                if atBottom {
                    proxy.scrollTo("chat-bottom", anchor: .bottom)
                } else if new.count > old.count && anchorAfterEarlier == nil {
                    unseen += new.count - old.count
                }
            }
            .onChange(of: view.earlier) {
                if let id = anchorAfterEarlier {
                    atBottom = false
                    proxy.scrollTo(id, anchor: .top)
                    anchorAfterEarlier = nil
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if !atBottom {
                    Button {
                        jumping = true
                        atBottom = true
                        unseen = 0
                        // Not the proxy: its scrollTo does nothing while the list coasts from a flick.
                        withAnimation { position.scrollTo(edge: .bottom) }
                    } label: {
                        Image(systemName: "arrow.down")
                            .font(.subheadline.weight(.semibold))
                            .frame(width: 48, height: 48)
                            .foregroundStyle(theme.color("foreground"))
                            .background(theme.color("raised"), in: Circle())
                            .overlay(alignment: .topTrailing) {
                                if unseen > 0 {
                                    Circle().fill(theme.color("accent")).frame(width: 12, height: 12)
                                }
                            }
                            .shadow(radius: 3)
                    }
                    .padding(12)
                    .accessibilityLabel(unseen > 0 ? "Jump to latest, \(unseen) new" : "Jump to latest")
                    .accessibilityIdentifier("chat-jump")
                }
            }
        }
    }

    @ViewBuilder
    private func row(_ row: ChatRow) -> some View {
        switch row {
        case .turn(let turn): self.turn(turn)
        case .run(let run):
            let key = OpenRows.runKey(run.id)
            ToolRunRow(run: run, open: run.asks || expanded.contains(key), outlivesTurn: run.live && !view.turnRuns) {
                // It stays open while a call in it asks.
                if !run.asks { toggle(key) }
            } calls: {
                ForEach(run.shown { expanded.contains($0) }, id: \.turn.id) { row in
                    self.turn(row.turn).padding(.leading, CGFloat(row.depth) * 18)
                }
            }
        }
    }

    @ViewBuilder
    private func turn(_ turn: ChatTurn) -> some View {
        switch turn.role {
        case .user:
            VStack(alignment: .trailing, spacing: 4) {
                HStack {
                    Spacer(minLength: 48)
                    PlainText(text: turn.text)
                        .font(.body)
                        .foregroundStyle(theme.color("foreground"))
                        .padding(.horizontal, 12)
                        .padding(.vertical, 8)
                        .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 16))
                        .textSelection(.enabled)
                        .contextMenu {
                            Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = turn.text }
                        }
                }
                if let notSent = turn.notSent {
                    NotSentRow(id: turn.id, notSent: notSent, enabled: store.canWrite && !chat.resolving.contains(turn.id)) {
                        Task { await chat.sendAgain(turn.id) }
                    } dismiss: {
                        Task { await chat.dismiss(turn.id) }
                    }
                }
            }
        case .assistant:
            VStack(alignment: .leading, spacing: 0) {
                MarkdownText(text: turn.text)
                    .foregroundStyle(theme.color("foreground"))
                CopyButton(text: turn.text, id: turn.id)
            }
        case .thinking:
            Button {
                toggle(turn.id)
            } label: {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        FoldChevron(open: expanded.contains(turn.id))
                        Text(turn.streaming ? "Thinking" : "Thought").font(.footnote).runningLight(turn.streaming, rest: "muted")
                    }
                    .frame(minHeight: 44)
                    if expanded.contains(turn.id) {
                        PlainText(text: turn.text).font(.footnote).italic().foregroundStyle(theme.color("muted")).multilineTextAlignment(.leading)
                            .padding(.leading, 18)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        case .tool:
            if let tool = turn.tool {
                // A plan that waits for an answer is there to be read first.
                let reading = !tool.plan.isEmpty && tool.state == .asking
                ToolCallRow(id: turn.id, tool: tool, expanded: reading || expanded.contains(turn.id)) {
                    if !reading { toggle(turn.id) }
                }
            }
        case .notice:
            PlainText(text: turn.text)
                .font(.footnote)
                .foregroundStyle(theme.color("dim"))
                .frame(maxWidth: .infinity)
                .multilineTextAlignment(.center)
        }
    }

    private func toggle(_ id: String) {
        let alone = view.rows.contains { if case .turn(let turn) = $0 { turn.id == id } else { false } }
        if expanded.contains(id) {
            withFold { _ = expanded.toggle(id, alone: alone) }
        } else {
            reader.open { _ = expanded.toggle(id, alone: alone) }
        }
    }
}

/// The transcript's last line while a turn runs: what the agent does right now and for how long. Stop is the composer's round button.
private struct ActivityLine: View {
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let view: ChatView

    var body: some View {
        HStack(spacing: 8) {
            // The light on the words says it runs.
            if reduceMotion && view.status != .blocked { ProgressView().controlSize(.small) }
            Text(words).font(.footnote).lineLimit(1).runningLight(view.status != .blocked, rest: "muted")
            if let started = view.turnStartedMs {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    Text(elapsed(since: Date(timeIntervalSince1970: Double(started) / 1000), now: context.date))
                        .font(.footnote.monospacedDigit())
                        .foregroundStyle(theme.color("dim"))
                }
            }
            Spacer(minLength: 8)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-activity")
    }

    private var words: String {
        if let activity = view.activity, !activity.isEmpty { return activity }
        switch view.status {
        case .blocked: return "Waiting for you"
        case .starting: return "Starting"
        default: return "Working"
        }
    }

    private func elapsed(since start: Date, now: Date) -> String {
        let seconds = max(0, Int(now.timeIntervalSince(start)))
        return "\(seconds / 60):" + String(format: "%02d", seconds % 60)
    }
}
