import KtrlrCore
import SwiftUI

/// The single observable source of the hub's state: the last snapshot, the link and when the data is from. Views read it; the
/// Rust hub pushes into it.
@MainActor @Observable
final class HubStore {
    /// Builds the hub around the listener the store gives it. Nil when there is no hub to connect to yet.
    typealias Factory = (HubListener) -> HubClient?

    private(set) var snapshot: Snapshot
    private(set) var link: LinkState
    /// What happened to the answer sent for a Needs you item, by item id. Gone once the item is.
    private(set) var answerStates: [String: AnswerState] = [:]
    /// How many snapshots the hub pushed to this store. Zero means the snapshot is still the cached copy from the last run.
    private(set) var pushedSnapshots = 0
    /// Why the ssh hub is not connected, when its connect did not end in `Connected`. Nil while the link is up or no connect has failed.
    private(set) var connectIssue: ConnectOutcome?
    /// The index of the device's route the live link uses, and the titles of all routes, so the app can say which one it is on.
    private(set) var routeInUse: Int?
    private(set) var routeTitles: [String] = []
    private let networkContext: NetworkContext
    private var client: HubClient?
    private var viaSsh = false
    private var connecting = false
    private var generation = 0
    private var relay: HubRelay
    private let networkWatcher = NetworkWatcher()
    private var watchingNetwork = false

    init(factory: Factory, network: NetworkContext = NetworkContext.standard()) {
        networkContext = network
        let relay = HubRelay()
        let client = factory(relay)
        self.relay = relay
        self.client = client
        snapshot = client?.snapshot() ?? Self.emptySnapshotValue
        link = client?.link() ?? .offline(reason: "no hub")
        relay.store = self
    }

    var hasHub: Bool { client != nil }

    /// Where the link goes through, such as "Home Wi-Fi", for a device with more than one route. Nil with one route or no link.
    var routeLabel: String? {
        guard routeTitles.count > 1, let routeInUse, routeTitles.indices.contains(routeInUse), isLive else { return nil }
        return routeTitles[routeInUse]
    }

    /// Names the routes of the device this hub reaches.
    func setRouteTitles(_ titles: [String]) {
        routeTitles = titles
    }

    /// The debug network override, for the Settings toggle.
    var debugNetwork: DebugNetwork? {
        get { networkContext.override }
        set {
            networkContext.override = newValue
            Task { await refreshNetwork() }
        }
    }

    /// The pinned and offered host keys when the hub's key is not the one the person trusted. The link stays shut until the device is removed.
    var changedHostKey: (pinned: String, offered: HostKey)? {
        if case .hostKeyChanged(let pinned, let offered) = connectIssue { (pinned, offered) } else { nil }
    }

    /// Replaces the hub: the old one is stopped, and the snapshot and link go back to what the new hub holds. `ssh` hubs connect
    /// with `connect()` and are told why they could not.
    func attach(ssh: Bool, factory: Factory, farewell: (@Sendable (any HubClient) async -> Void)? = nil) {
        if let old = client {
            Task {
                await farewell?(old)
                await old.stop()
                await old.disconnect()
            }
        }
        relay.store = nil
        generation += 1
        relay = HubRelay()
        connectIssue = nil
        routeInUse = nil
        routeTitles = []
        connecting = false
        pushedSnapshots = 0
        answerStates = [:]
        viaSsh = ssh
        let client = factory(relay)
        self.client = client
        snapshot = client?.snapshot() ?? Self.emptySnapshotValue
        link = client?.link() ?? .offline(reason: "no hub")
        relay.store = self
    }

    /// Drops the hub, as when the person removes the device.
    /// `farewell` is the last thing said to the old hub, before its link closes. Nothing here waits for it.
    func detach(farewell: (@Sendable (any HubClient) async -> Void)? = nil) {
        attach(ssh: false, factory: { _ in nil }, farewell: farewell)
    }

    var hasData: Bool { snapshot.asOfMs > 0 }

    var isLive: Bool {
        if case .connected = link { true } else { false }
    }

    /// Writes are off while the hub is not connected, and nothing is queued for later.
    var canWrite: Bool { isLive }

    /// When the snapshot was read, for the "as of" text.
    var asOf: Date? {
        hasData ? Date(timeIntervalSince1970: Double(snapshot.asOfMs) / 1000) : nil
    }

    func start() {
        guard client != nil else { return }
        if !watchingNetwork {
            watchingNetwork = true
            networkWatcher.start { [weak self] in
                DispatchQueue.main.async { MainActor.assumeIsolated { self?.wake() } }
            }
        }
        if viaSsh {
            Task { await connect() }
        } else if let client {
            Task { await client.start() }
        }
    }

    /// Opens the ssh link. A hub that cannot be reached is tried again by the core on its own, and the store hears the link when it
    /// comes up. Any other failure waits for the person; `wake` tries both again.
    private func connect() async {
        guard let client, viaSsh, !connecting else { return }
        connecting = true
        let mine = generation
        link = .connecting
        await refreshNetwork()
        guard mine == generation else { return }
        let outcome = await client.connectAndRetry()
        guard mine == generation else { return }
        connecting = false
        if case .connected = outcome {
            connectIssue = nil
            routeInUse = client.routeInUse().map(Int.init)
        } else {
            connectIssue = outcome
            link = .offline(reason: outcome.userMessage)
        }
    }

    /// The app came to the foreground or the network changed.
    func wake() {
        guard viaSsh, connectIssue != nil else {
            client?.wake()
            if viaSsh { Task { await refreshNetwork() } }
            return
        }
        // A changed host key is a hard stop: nothing retries until the person removes the device.
        if changedHostKey == nil { Task { await connect() } }
    }

    /// Tells the core which network this is, so it dials the routes that fit it. A live link over a route that no longer fits is closed
    /// there and the hub reconnects on its own.
    func refreshNetwork() async {
        guard let client, viaSsh else { return }
        let mine = generation
        let network = await networkContext.network(for: networkWatcher.kind)
        guard mine == generation else { return }
        await client.setNetwork(network: network)
        routeInUse = client.routeInUse().map(Int.init)
    }

    /// Pull to refresh: reads again when connected, tries the link again when not.
    func refresh() async {
        guard let client else { return }
        if isLive {
            try? await client.refresh()
        } else {
            wake()
        }
    }

    /// Every item that needs the person, newest first: the one source of the list, the bar's count and the marks in the tree.
    var needsYou: [NeedsYouItem] { snapshot.needsYou }

    var needsYouCount: Int { snapshot.needsYou.count }

    /// Sends the answer behind one option of an item. Nothing is queued: with the hub away nothing is sent. The item leaves the
    /// list when the daemon's next snapshot no longer has it, so a sent answer stays on screen as "Sent" until then.
    func answer(_ item: NeedsYouItem, option index: Int) async {
        guard item.options.indices.contains(index) else { return }
        let answer = item.options[index].answer ?? (item.source == .ask ? askAnswer(item: item, picks: [UInt32(index)], text: nil) : nil)
        guard let answer else { return }
        await send(answer, for: item, option: index)
    }

    /// Sends the picks and typed text of an ask. The core builds the call and refuses what the daemon would.
    func answer(_ item: NeedsYouItem, picks: [UInt32], text: String?) async {
        guard let answer = askAnswer(item: item, picks: picks, text: text) else { return }
        await send(answer, for: item, option: picks.first.map(Int.init) ?? -1)
    }

    private func send(_ answer: Answer, for item: NeedsYouItem, option index: Int) async {
        guard let client, canWrite else { return }
        if case .sending = answerStates[item.id] { return }
        answerStates[item.id] = .sending(option: index)
        do {
            try await client.answer(answer: answer)
            answerStates[item.id] = .sent(option: index)
            if let target = answer.target { markSeen(target) }
        } catch HubError.Failed(let kind, let message) {
            if kind == "not_found" || kind == "conflict" {
                answerStates[item.id] = .elsewhere
                await refresh()
            } else {
                answerStates[item.id] = .failed(option: index, message: message)
            }
        } catch {
            answerStates[item.id] = .failed(option: index, message: error.plainText)
        }
    }

    func openTerminal(address: String, cols: UInt16, rows: UInt16, palette: TermPalette, listener: TerminalListener) async throws -> Terminal {
        guard let client else { throw HubError.Failed(kind: "unavailable", message: "no hub") }
        return try await client.openTerminal(address: address, cols: cols, rows: rows, palette: palette, listener: listener)
    }

    func openConversation(session: String, agent: String, listener: ConversationListener) async throws -> Conversation {
        guard let client else { throw HubError.Failed(kind: "unavailable", message: "no hub") }
        return try await client.openConversation(session: session, agent: agent, listener: listener)
    }

    /// The hub for a write. Nothing is queued: with the hub away the call fails and nothing is sent.
    private func writer() throws -> HubClient {
        guard let client, canWrite else { throw HubError.Failed(kind: "unavailable", message: "the hub is not connected") }
        return client
    }

    /// Reads the hub again and answers what it holds now, before the same rows reach `snapshot`.
    func readAgain() async throws -> Snapshot {
        let client = try writer()
        try await client.refresh()
        return client.snapshot()
    }

    /// Starts a stopped session or stops an active one. The daemon's event brings the new state.
    func run(_ action: SessionAction, on session: String) async throws {
        try await writer().runSessionAction(session: session, action: action)
    }

    func recycleRisk(of session: String) async throws -> RecycleRisk {
        try await writer().recycleRisk(session: session)
    }

    /// Recycles without force: work at risk comes back as `refused` with the lists.
    func recycle(_ session: String) async throws -> RecycleOutcome {
        try await writer().recycleSession(session: session)
    }

    func rename(_ session: String, to name: String) async throws {
        try await writer().renameSession(session: session, name: name)
    }

    /// Starts an agent or a terminal in a session and answers its part id. It is in the snapshot the hub pushes before this answers.
    func openPart(_ part: NewPart, in session: String) async throws -> String {
        try await writer().openPart(session: session, part: part)
    }

    func closePart(session: String, part: String) async throws {
        try await writer().closePart(session: session, part: part)
    }

    func closeTerminal(address: String) async throws {
        try await writer().closeTerminal(address: address)
    }

    func renamePart(session: String, part: String, to name: String) async throws {
        try await writer().renamePart(session: session, part: part, name: name)
    }

    func renameTerminal(machine: String, address: String, to name: String) async throws {
        try await writer().renameTerminal(machine: machine, address: address, name: name)
    }

    func agents(on machine: String) async throws -> [AgentChoice] {
        try await writer().agentsOn(machine: machine)
    }

    func pastConversations(in session: String, agent: String, query: String) async throws -> PastConversations {
        try await writer().sessionConversations(session: session, agent: agent, query: query)
    }

    /// Sends an answer that is not tied to a Needs you item, such as the chat's docked ask. Nothing is queued: with the hub away it fails.
    func send(answer: Answer) async throws {
        guard let client, canWrite else { throw HubError.Failed(kind: "unavailable", message: "the hub is not connected") }
        try await client.answer(answer: answer)
        if let target = answer.target { markSeen(target) }
    }

    /// Marks the hub's notifications about something the person dealt with here as read, so that its badge does not grow. Best
    /// effort: nothing waits for it and a failure changes nothing.
    func markSeen(_ target: PushTarget) {
        guard let client, canWrite else { return }
        Task { try? await client.markSeen(target: target) }
    }

    func unreadNeeds() async throws -> UnreadNeeds {
        try await writer().unreadNeeds()
    }

    func pushList() async throws -> PushPhones {
        try await writer().pushList()
    }

    func pushRegister(device: String, name: String, handle: String, relay: String, key: Data, showQuestion: Bool) async throws {
        try await writer().pushRegister(device: device, name: name, handle: handle, relay: relay, key: key, showQuestion: showQuestion)
    }

    func pushUnregister(device: String) async throws {
        try await writer().pushUnregister(device: device)
    }

    /// What a machine offers a new session. Fails while the hub is away: nothing here is answered from a cache.
    func newSessionChoices(machine: String) async throws -> NewSessionChoices {
        guard let client, canWrite else { throw HubError.Failed(kind: "unavailable", message: "the hub is not connected") }
        return try await client.newSessionChoices(machine: machine)
    }

    func newSessionDefaultAgent(machine: String, repo: RepoChoice?) async -> String? {
        guard let client, canWrite else { return nil }
        return await client.newSessionDefaultAgent(machine: machine, repo: repo)
    }

    func pastConversations(form: NewSessionForm, query: String) async throws -> PastConversations {
        try await writer().pastConversations(form: form, query: query)
    }

    /// Starts the session. The daemon answers while it is still creating; its state arrives with the snapshots.
    func createSession(form: NewSessionForm) async throws -> CreatedSession {
        guard let client, canWrite else { throw HubError.Failed(kind: "unavailable", message: "the hub is not connected") }
        return try await client.createSession(form: form)
    }

    func createFailure(runId: String) async -> String? {
        guard let client else { return nil }
        return try? await client.createFailure(runId: runId)
    }

    func newTerminalFolders(machine: String) async throws -> NewTerminalFolders {
        try await writer().newTerminalFolders(machine: machine)
    }

    /// Starts a plain terminal. It is in the snapshot the hub pushes before this answers.
    func startTerminal(machine: String, path: String?) async throws -> StartedTerminal {
        try await writer().startTerminal(machine: machine, path: path)
    }

    fileprivate func apply(link: LinkState) {
        self.link = link
        if case .connected = link {
            routeInUse = client?.routeInUse().map(Int.init)
            // The core's own retry got through after a connect that could not reach the hub.
            connectIssue = nil
        }
    }

    private static let emptySnapshotValue = Snapshot(asOfMs: 0, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: [])

    fileprivate func apply(snapshot: Snapshot) {
        self.snapshot = snapshot
        pushedSnapshots += 1
        let ids = Set(snapshot.needsYou.map(\.id))
        answerStates = answerStates.filter { ids.contains($0.key) }
    }
}

private extension Answer {
    /// What the notification of the answered question is about. Nil for an ask: the daemon marks its row read itself, and a read of the
    /// ask's session would also take the row of another agent that still waits there.
    var target: PushTarget? {
        switch self {
        case .permission(let session, let agent, _, _), .question(let session, let agent, _, _):
            let machine = session.split(separator: "/").dropLast().first.map(String.init) ?? "local"
            return PushTarget(machine: machine, session: session, agent: agent, terminal: nil)
        case .terminalDigit(let terminal, _):
            let machine = terminal.split(separator: "/").dropLast().first.map(String.init) ?? "local"
            return PushTarget(machine: machine, session: nil, agent: nil, terminal: terminal)
        case .ask:
            return nil
        }
    }
}

/// What became of the answer sent for one item.
enum AnswerState: Equatable {
    case sending(option: Int)
    case sent(option: Int)
    case failed(option: Int, message: String)
    /// The daemon said it was already answered or gone.
    case elsewhere
}

/// Receives the Rust hub's callbacks on its own threads and hands them to the store on the main queue, in the order they came.
final class HubRelay: HubListener, @unchecked Sendable {
    weak var store: HubStore?

    func onLink(link: LinkState) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.store?.apply(link: link) }
        }
    }

    func onSnapshot(snapshot: Snapshot) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.store?.apply(snapshot: snapshot) }
        }
    }
}
