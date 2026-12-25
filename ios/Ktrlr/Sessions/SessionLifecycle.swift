import KtrlrCore
import SwiftUI

extension SessionAction {
    var title: String {
        switch self {
        case .start: "Start"
        case .stop: "Stop"
        case .recycle: "Recycle"
        case .rename: "Rename"
        }
    }

    var symbol: String {
        switch self {
        case .start: "play"
        case .stop: "stop"
        case .recycle: "arrow.triangle.2.circlepath"
        case .rename: "pencil"
        }
    }

    /// The past tense for "Couldn't ..." messages.
    var verb: String { title.lowercased() }
}

/// Where the recycle sheet is: the daemon's check comes first, and the Recycle button exists only once it found nothing to lose.
enum RecycleStep: Equatable {
    case checking
    case confirm(RecycleRisk)
    /// Work would be lost: the lists are shown and there is no way to go on from the phone.
    case refused(RecycleRisk)
    case recycling(RecycleRisk)
    case failed(String)

    static func after(_ risk: RecycleRisk) -> RecycleStep {
        recycleRefused(risk: risk) ? .refused(risk) : .confirm(risk)
    }
}

/// One list of the refusal: its heading with the count, and the git lines.
struct RiskSection: Equatable, Identifiable {
    let title: String
    let lines: [String]
    var id: String { title }

    static func sections(of risk: RecycleRisk) -> [RiskSection] {
        [("Changed files", risk.dirty), ("Unpushed commits", risk.unpushed)]
            .filter { !$0.1.isEmpty }
            .map { RiskSection(title: "\($0.0) (\($0.1.count))", lines: $0.1) }
    }
}

/// A row a person can act on.
enum ActionRow: Hashable {
    case session(String)
    case part(session: String, part: String)
    /// A terminal no session owns.
    case terminal(address: String, machine: String)
}

/// The actions of one screen: which sheet is open, which row is being renamed and which calls are in flight. The branch and the tree each
/// own one, so a sheet opens over the screen that asked.
@MainActor @Observable
final class SessionLifecycle {
    struct Target: Equatable, Identifiable {
        let id: String
        let name: String
        /// What a Stop ends and what it keeps.
        var message = ""
    }

    struct Closing: Equatable {
        let row: ActionRow
        /// What closes: an agent, a terminal, or the chat that ends with its last agent.
        let name: String
        /// Where it is, under the title that already names it.
        let place: String
        let question: CloseQuestion
    }

    struct Failure: Equatable {
        let title: String
        let name: String
        let message: String
        /// Runs what failed once more.
        var retry: (@MainActor () -> Void)?

        static func == (a: Failure, b: Failure) -> Bool { a.title == b.title && a.name == b.name && a.message == b.message }
    }

    /// The one sheet that is open.
    enum Sheet: Identifiable {
        case stop(Target)
        case close(Closing)
        case recycle(Target)
        case add(Session)
        case failed(Failure)

        var id: String {
            switch self {
            case .stop: "stop"
            case .close: "close"
            case .recycle: "recycle"
            case .add: "add"
            case .failed: "failed"
            }
        }
    }

    var stopping: Target?
    var closing: Closing?
    var recycling: Target?
    /// The session that gets a new agent or terminal.
    var adding: Session?
    var failure: Failure?
    private(set) var recycleStep = RecycleStep.checking
    private(set) var renaming: ActionRow?
    private var oldName = ""
    var newName = ""
    /// Where the rename field is on the screen: a tap outside it saves.
    @ObservationIgnored var renameFrame = CGRect.zero
    /// A name that was sent, until the hub's rows carry it.
    private var sentNames: [ActionRow: String] = [:]
    private(set) var busy: Set<ActionRow> = []
    /// Called after a session was recycled, so its own screen can close.
    var onRecycled: (String) -> Void = { _ in }
    /// Called after a part or a terminal was closed.
    var onClosed: (ActionRow) -> Void = { _ in }
    /// Called with a session and its new part.
    var onAdded: (String, String) -> Void = { _, _ in }

    var sheet: Sheet? {
        if let failure { return .failed(failure) }
        if let stopping { return .stop(stopping) }
        if let closing { return .close(closing) }
        if let recycling { return .recycle(recycling) }
        return adding.map { .add($0) }
    }

    /// Closes the open sheet. A failure of another row can lie over a recycle in flight, which then shows again.
    func closeSheet() {
        if failure != nil {
            failure = nil
            return
        }
        stopping = nil
        closing = nil
        recycling = nil
        adding = nil
    }

    func isBusy(_ session: Session) -> Bool { busy.contains(.session(session.id)) }

    /// A tap on an action: Start runs at once, Rename turns the name into a field, the others open their sheet first.
    func choose(_ action: SessionAction, for session: Session, store: HubStore) {
        let target = Target(id: session.id, name: session.name, message: action == .stop ? stopMessage(session: session) : "")
        switch action {
        case .start:
            Task { await run(.start, on: target, store: store) }
        case .stop:
            stopping = target
        case .rename:
            startRename(.session(session.id), name: session.name)
        case .recycle:
            startRecycle(target, store: store)
        }
    }

    func run(_ action: SessionAction, on target: Target, store: HubStore) async {
        let work = Work(row: .session(target.id), title: "Couldn't \(action.verb) the session", name: target.name) {
            try await store.run(action, on: target.id)
        } isDone: { snapshot in
            let state = snapshot.sessions.first { $0.id == target.id }?.state
            return action == .start ? state == "active" : state == nil || state == "stopped"
        } refusal: { error in
            action == .stop ? error.stoppedTooEarly : nil
        }
        await send(work, store: store)
    }

    /// One call for a row, kept whole so that Try again can run it once more.
    private struct Work {
        let row: ActionRow
        /// The failure sheet's title and the name under it.
        let title: String
        let name: String
        let call: @MainActor () async throws -> Void
        /// Whether the hub's rows show that it happened already.
        let isDone: @MainActor (Snapshot) -> Bool
        /// The words for a failure that Try again cannot help, because `isDone` cannot tell it from a call that worked.
        var refusal: @MainActor (any Error) -> String? = { _ in nil }
        var finished: @MainActor () -> Void = {}
    }

    /// Runs the call. While it is in flight the row takes no other.
    private func send(_ work: Work, store: HubStore) async {
        guard busy.insert(work.row).inserted else { return }
        defer { busy.remove(work.row) }
        do {
            try await work.call()
            work.finished()
        } catch {
            if let refused = work.refusal(error) {
                failure = Failure(title: work.title, name: work.name, message: refused)
            } else {
                fail(work, saying: error.actionText, store: store)
            }
        }
    }

    private func fail(_ work: Work, saying message: String, store: HubStore) {
        failure = Failure(title: work.title, name: work.name, message: message) { [weak self] in
            Task { await self?.sendAgain(work, after: message, store: store) }
        }
    }

    /// A call that got no answer may have gone through, so the rows are read first and it is sent again only when they do not show it.
    private func sendAgain(_ work: Work, after message: String, store: HubStore) async {
        guard busy.insert(work.row).inserted else { return }
        let now = try? await store.readAgain()
        busy.remove(work.row)
        guard let now else { return fail(work, saying: message, store: store) }
        if work.isDone(now) { return work.finished() }
        await send(work, store: store)
    }

    // MARK: Add

    /// The parts a session had before a start that got no answer.
    private var unansweredAdds: [String: Set<String>] = [:]

    /// Starts an agent or a terminal and answers its part id. After a start that got no answer the rows are read first, and a new part of
    /// the same kind is taken for the one that was asked for.
    func add(_ part: NewPart, to session: Session, store: HubStore) async throws -> String {
        func parts(_ snapshot: Snapshot) -> [TreePart] {
            snapshot.sessions.first { $0.id == session.id }.map { sessionParts(session: $0, needsYou: []) } ?? []
        }
        if let before = unansweredAdds[session.id] {
            let came = parts(try await store.readAgain()).first { !before.contains($0.id) && $0.isKind(of: part) }
            unansweredAdds[session.id] = nil
            if let came { return came.id }
        }
        let before = Set(parts(store.snapshot).map(\.id))
        do {
            return try await store.openPart(part, in: session.id)
        } catch {
            if error.mayHaveHappened { unansweredAdds[session.id] = before }
            throw error
        }
    }

    // MARK: Close

    func askToClose(_ part: TreePart, of session: Session) {
        guard let question = closeQuestion(session: session, part: part.id, name: part.name) else { return }
        closing = Closing(row: .part(session: session.id, part: part.id), name: question.endsChat ? session.name : part.name, place: session.name, question: question)
    }

    func askToClose(_ row: TreeLoose) {
        closing = Closing(row: .terminal(address: row.terminal.address, machine: row.terminal.machine), name: row.name,
                          place: "Terminal on \(machineLabel(machine: row.terminal.machine))", question: closeTerminalQuestion(name: row.name))
    }

    func close(_ closing: Closing, store: HubStore) async {
        let work = Work(row: closing.row, title: closing.question.endsChat ? "Couldn't end the chat" : "Couldn't close it", name: closing.name) {
            switch closing.row {
            case .part(let session, let part): try await store.closePart(session: session, part: part)
            case .terminal(let address, _): try await store.closeTerminal(address: address)
            case .session: break
            }
        } isDone: { snapshot in
            switch closing.row {
            case .part(let id, let part):
                guard let session = snapshot.sessions.first(where: { $0.id == id }) else { return true }
                return !sessionParts(session: session, needsYou: []).contains { $0.id == part }
            case .terminal(let address, let machine):
                // An offline machine lists no terminals, which does not say that this one ended.
                return !snapshot.machines.contains { $0.name == machine && $0.stale } && !snapshot.looseTerminals.contains { $0.address == address }
            case .session: return false
            }
        } finished: { [weak self] in
            self?.onClosed(closing.row)
        }
        await send(work, store: store)
    }

    // MARK: Rename

    func startRename(_ row: ActionRow, name: String) {
        oldName = name
        newName = name
        renaming = row
    }

    func cancelRename() { renaming = nil }

    /// What a row is called now: the name that was sent, while the hub's rows do not have it yet.
    func name(of row: ActionRow, _ known: String) -> String { sentNames[row] ?? known }

    /// Saves the field. An empty or unchanged name leaves everything as it was.
    @discardableResult
    func saveRename(store: HubStore) -> Task<Void, Never>? {
        guard let row = renaming else { return nil }
        renaming = nil
        let name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != oldName else { return nil }
        return Task { [oldName] in await rename(row, from: oldName, to: name, store: store) }
    }

    private func rename(_ row: ActionRow, from old: String, to name: String, store: HubStore) async {
        let work = Work(row: row, title: "Couldn't rename it", name: old) { [weak self] in
            self?.sentNames[row] = name
            defer { self?.sentNames[row] = nil }
            switch row {
            case .session(let id): try await store.rename(id, to: name)
            case .part(let session, let part): try await store.renamePart(session: session, part: part, to: name)
            case .terminal(let address, let machine): try await store.renameTerminal(machine: machine, address: address, to: name)
            }
        } isDone: { snapshot in
            // A part's rename reads the layout itself before it writes.
            guard case .session(let id) = row else { return false }
            return snapshot.sessions.first { $0.id == id }?.name == name
        }
        await send(work, store: store)
    }

    // MARK: Recycle

    func startRecycle(_ target: Target, store: HubStore) {
        recycleStep = .checking
        recycling = target
        Task { await check(target, store: store) }
    }

    private func check(_ target: Target, store: HubStore) async {
        do {
            let risk = try await store.recycleRisk(of: target.id)
            if recycling == target { recycleStep = .after(risk) }
        } catch {
            if recycling == target { recycleStep = .failed(error.plainText) }
        }
    }

    /// The confirmed recycle. The daemon checks again, so work made since the sheet opened still refuses it.
    func recycle(store: HubStore) async {
        guard let target = recycling, case .confirm(let risk) = recycleStep, busy.insert(.session(target.id)).inserted else { return }
        defer { busy.remove(.session(target.id)) }
        recycleStep = .recycling(risk)
        do {
            switch try await store.recycle(target.id) {
            case .recycled:
                if recycling == target { recycling = nil }
                onRecycled(target.id)
            case .refused(let risk):
                recycleStep = .refused(risk)
            }
        } catch {
            recycleStep = .failed(error.actionText)
        }
    }

    /// Try again after a failed check or recycle: a recycle that got no answer may have gone through, so the session is looked up first.
    func recycleAgain(_ target: Target, store: HubStore) async {
        guard case .failed(let message) = recycleStep else { return }
        recycleStep = .checking
        guard let now = try? await store.readAgain() else {
            if recycling == target { recycleStep = .failed(message) }
            return
        }
        guard recycling == target else { return }
        let state = now.sessions.first { $0.id == target.id }?.state
        if state == nil || state == "recycled" {
            recycling = nil
            onRecycled(target.id)
        } else {
            await check(target, store: store)
        }
    }
}

/// The buttons of a session's actions, for a menu or a context menu. Only what the core says the session offers is listed.
struct SessionActionButtons: View {
    @Environment(HubStore.self) private var store
    let session: Session
    let lifecycle: SessionLifecycle

    var body: some View {
        ForEach(sessionActions(session: session), id: \.self) { action in
            Button {
                lifecycle.choose(action, for: session, store: store)
            } label: {
                Label(action.title, systemImage: action.symbol)
            }
            .disabled(!store.canWrite || lifecycle.isBusy(session))
            .accessibilityIdentifier("session-action-\(action.verb)")
        }
        .plainMenuRows()
    }
}

/// The trailing swipe of a session row: Stop for a running session, Start for a stopped one. Stop still asks, so the swipe
/// never ends a turn by itself.
struct SessionSwipeAction: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let session: Session
    let lifecycle: SessionLifecycle

    var body: some View {
        if store.canWrite, let action = sessionActions(session: session).first(where: { $0 == .stop || $0 == .start }) {
            Button {
                lifecycle.choose(action, for: session, store: store)
            } label: {
                Label(action.title, systemImage: action.symbol)
            }
            .tint(theme.color(action == .stop ? "danger" : "accent"))
            .accessibilityIdentifier("session-swipe-\(action.verb)")
        }
    }
}

/// The actions of one agent or terminal of a session, for a menu or a context menu.
struct PartActionButtons: View {
    @Environment(HubStore.self) private var store
    let session: Session
    let part: TreePart
    let lifecycle: SessionLifecycle

    var body: some View {
        let row = ActionRow.part(session: session.id, part: part.id)
        RowActionButtons(name: part.name, rename: part.canRename ? { lifecycle.startRename(row, name: part.name) } : nil,
                         closeTitle: part.agent == nil ? "Close terminal" : "Close agent",
                         close: part.canClose(in: session) ? { lifecycle.askToClose(part, of: session) } : nil)
            .disabled(!store.canWrite || lifecycle.busy.contains(row))
    }
}

/// The actions of a terminal no session owns.
struct LooseActionButtons: View {
    @Environment(HubStore.self) private var store
    let row: TreeLoose
    let lifecycle: SessionLifecycle

    var body: some View {
        RowActionButtons(name: row.name, rename: row.canRename ? { lifecycle.startRename(row.target, name: row.name) } : nil,
                         closeTitle: "Close terminal", close: { lifecycle.askToClose(row) })
            .disabled(!store.canWrite || lifecycle.busy.contains(row.target))
    }
}

extension TreeLoose {
    var target: ActionRow { .terminal(address: terminal.address, machine: terminal.machine) }
}

/// Opens the sheet for a new agent or terminal, while the session can take one.
struct AddPartButton: View {
    @Environment(HubStore.self) private var store
    let session: Session
    let lifecycle: SessionLifecycle

    var body: some View {
        if takesNewPart(session: session) {
            Button("New agent or terminal", systemImage: "plus") { lifecycle.adding = session }
                .disabled(!store.canWrite)
                .accessibilityIdentifier("session-add")
                .plainMenuRows()
        }
    }
}

/// Rename, Copy name and Close. An action the row cannot take is left out.
struct RowActionButtons: View {
    let name: String
    var rename: (() -> Void)?
    let closeTitle: String
    var close: (() -> Void)?

    var body: some View {
        Group {
            if let rename {
                Button("Rename", systemImage: "pencil", action: rename)
                    .accessibilityIdentifier("part-action-rename")
            }
            Button("Copy name", systemImage: "doc.on.doc") { UIPasteboard.general.string = name }
                .accessibilityIdentifier("part-action-copy")
            if let close {
                Button(closeTitle, systemImage: "xmark", action: close)
                    .accessibilityIdentifier("part-action-close")
            }
        }
        .plainMenuRows()
    }
}

extension View {
    /// Menu rows in the menu's own colour. Without it their icons take the window's accent tint. Stop, Recycle and Close carry no
    /// destructive role for the same reason: the system draws that role red, and each of them asks before it ends anything.
    func plainMenuRows() -> some View {
        tint(.primary)
    }
}

extension TreePart {
    func isKind(of new: NewPart) -> Bool {
        switch new {
        case .terminal: agent == nil
        case .agent(let program, _): agent != nil && self.program == program
        }
    }

    func canClose(in session: Session) -> Bool { !session.stale && session.state == "active" }
}

/// The trailing swipe of a part. It still asks, so the swipe never ends anything by itself.
struct CloseSwipeAction: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let close: () -> Void

    var body: some View {
        if store.canWrite {
            Button("Close", systemImage: "xmark", action: close)
                .tint(theme.color("danger"))
                .accessibilityIdentifier("part-swipe-close")
        }
    }
}

/// A name while it is renamed: the same text in the same place, all of it selected. Done and a tap elsewhere save. Swiping the keyboard
/// away keeps the old name.
struct RenameField: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    @Bindable var lifecycle: SessionLifecycle
    let font: Font
    @State private var selection: TextSelection?
    @FocusState private var isTyping: Bool

    var body: some View {
        TextField("Name", text: $lifecycle.newName, selection: $selection)
            .font(font)
            .foregroundStyle(theme.color("foreground"))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(.done)
            .focused($isTyping)
            .onSubmit { lifecycle.saveRename(store: store) }
            .task { isTyping = true }
            .onChange(of: isTyping) { _, typing in
                if typing {
                    selection = TextSelection(range: lifecycle.newName.startIndex..<lifecycle.newName.endIndex)
                } else {
                    lifecycle.cancelRename()
                }
            }
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { lifecycle.renameFrame = $0 }
            .accessibilityIdentifier("rename-field")
    }
}

extension View {
    /// The sheets of a screen's actions, and the tap outside a rename that saves it.
    func sessionLifecycle(_ lifecycle: SessionLifecycle) -> some View {
        modifier(SessionLifecycleSheets(lifecycle: lifecycle))
    }
}

private struct SessionLifecycleSheets: ViewModifier {
    @Environment(HubStore.self) private var store
    let lifecycle: SessionLifecycle

    func body(content: Content) -> some View {
        content
            .simultaneousGesture(
                SpatialTapGesture(coordinateSpace: .global).onEnded { tap in
                    if !lifecycle.renameFrame.insetBy(dx: -8, dy: -8).contains(tap.location) { lifecycle.saveRename(store: store) }
                },
                including: lifecycle.renaming == nil ? .subviews : .all
            )
            .sheet(item: Binding(get: { lifecycle.sheet }, set: { if $0 == nil { lifecycle.closeSheet() } })) { sheet in
                LifecycleSheet(sheet: sheet, lifecycle: lifecycle)
            }
    }
}

struct LifecycleSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let sheet: SessionLifecycle.Sheet
    let lifecycle: SessionLifecycle

    var body: some View {
        switch sheet {
        case .stop(let target):
            ActionSheet(title: "Stop this session?", name: target.name, cancelIdentifier: "session-stop-cancel",
                        primary: SheetPrimary(title: "Stop session", isDanger: true, isEnabled: store.canWrite, identifier: "session-stop-confirm") {
                            lifecycle.closeSheet()
                            Task { await lifecycle.run(.stop, on: target, store: store) }
                        }, dismiss: lifecycle.closeSheet) { words(target.message) }
        case .close(let closing):
            ActionSheet(title: closing.question.title, name: closing.place, cancelIdentifier: "part-close-cancel",
                        primary: SheetPrimary(title: closing.question.confirm, isDanger: true, isEnabled: store.canWrite, identifier: "part-close-confirm") {
                            lifecycle.closeSheet()
                            Task { await lifecycle.close(closing, store: store) }
                        }, dismiss: lifecycle.closeSheet) { words(closing.question.message) }
        case .recycle(let target):
            RecycleSheet(target: target, lifecycle: lifecycle)
        case .add(let session):
            AddPartSheet(session: session, lifecycle: lifecycle) { part in
                lifecycle.closeSheet()
                lifecycle.onAdded(session.id, part)
            }
        case .failed(let failure):
            ActionSheet(title: failure.title, name: failure.name, cancel: "Close", cancelIdentifier: "failure-close",
                        primary: failure.retry.map { retry in
                            SheetPrimary(title: "Try again", isEnabled: store.canWrite, identifier: "failure-retry") {
                                lifecycle.closeSheet()
                                retry()
                            }
                        }, dismiss: lifecycle.closeSheet) { words(failure.message).accessibilityIdentifier("failure-message") }
        }
    }

    private func words(_ text: String) -> some View {
        Text(text).foregroundStyle(theme.color("muted"))
    }
}

/// What a recycle would lose, read before anything is changed. With work at risk the sheet lists it and only closes.
struct RecycleSheet: View {
    @Environment(HubStore.self) private var store
    let target: SessionLifecycle.Target
    let lifecycle: SessionLifecycle

    var body: some View {
        ActionSheet(title: isRefused ? "Can't recycle this session" : "Recycle this session?", name: target.name, cancel: isRefused ? "Close" : "Cancel",
                    cancelIdentifier: "recycle-close", primary: primary, dismiss: lifecycle.closeSheet) {
            RecycleBody(step: lifecycle.recycleStep)
        }
    }

    private var isRefused: Bool {
        if case .refused = lifecycle.recycleStep { true } else { false }
    }

    /// Faded in its place until the check found nothing to lose, and gone when it found something.
    private var primary: SheetPrimary? {
        let recycle = { (working: Bool, enabled: Bool) in
            SheetPrimary(title: working ? "Recycling" : "Recycle session", isDanger: true, isWorking: working, isEnabled: enabled && store.canWrite, identifier: "recycle-confirm") {
                Task { await lifecycle.recycle(store: store) }
            }
        }
        return switch lifecycle.recycleStep {
        case .checking: recycle(false, false)
        case .confirm: recycle(false, true)
        case .recycling: recycle(true, false)
        case .refused: nil
        case .failed: SheetPrimary(title: "Try again", isEnabled: store.canWrite, identifier: "recycle-retry") {
            Task { await lifecycle.recycleAgain(target, store: store) }
        }
        }
    }
}

/// The words and lists of the recycle sheet for one step, apart from its buttons so a test can draw each step.
struct RecycleBody: View {
    @Environment(\.theme) private var theme
    let step: RecycleStep

    var body: some View {
        switch step {
        case .checking:
            HStack(spacing: 10) {
                ProgressView()
                Text("Checking for unsaved work\u{2026}").foregroundStyle(theme.color("muted"))
            }
            .accessibilityIdentifier("recycle-checking")
        case .confirm(let risk), .recycling(let risk):
            Text(Self.allClear(risk))
                .foregroundStyle(theme.color("muted"))
                .accessibilityIdentifier("recycle-clear")
            Text("Its terminals end and its name is free again.")
                .foregroundStyle(theme.color("muted"))
        case .refused(let risk):
            Label("This session has work that would be lost. Commit and push it, then recycle again.", systemImage: "exclamationmark.triangle")
                .foregroundStyle(theme.color("warning"))
                .accessibilityIdentifier("recycle-refused")
            if let branch = risk.branch {
                Text("On \(branch)").font(.subheadline).foregroundStyle(theme.color("muted"))
            }
            ForEach(RiskSection.sections(of: risk)) { section in
                VStack(alignment: .leading, spacing: 6) {
                    Text(section.title).font(.subheadline.weight(.semibold)).foregroundStyle(theme.color("foreground"))
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(section.lines.enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(.system(.footnote, design: .monospaced))
                                .foregroundStyle(theme.color("foreground"))
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(12)
                    .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 10))
                }
            }
        case .failed(let message):
            Label(message, systemImage: "exclamationmark.triangle")
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("recycle-failed")
        }
    }

    static func allClear(_ risk: RecycleRisk) -> String {
        if risk.reason != nil { return "This session has no checkout, so nothing can be lost." }
        if !risk.owned { return "Its folder is yours and stays as it is." }
        return "No uncommitted or unpushed work."
    }
}
