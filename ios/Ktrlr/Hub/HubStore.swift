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
    let hasHub: Bool
    private let client: HubClient?
    private let relay = HubRelay()
    private let network = NetworkWatcher()

    init(factory: Factory) {
        let client = factory(relay)
        self.client = client
        hasHub = client != nil
        snapshot = client?.snapshot() ?? Snapshot(asOfMs: 0, sessions: [], machines: [], looseTerminals: [], needsYou: [])
        link = client?.link() ?? .offline(reason: "no hub")
        relay.store = self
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
        guard let client else { return }
        network.start { [weak self] in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.wake() } }
        }
        Task { await client.start() }
    }

    /// The app came to the foreground or the network changed.
    func wake() {
        client?.wake()
    }

    /// Pull to refresh: reads again when connected, tries the link again when not.
    func refresh() async {
        guard let client else { return }
        if isLive {
            try? await client.refresh()
        } else {
            client.wake()
        }
    }

    /// Every item that needs the person, newest first: the one source of the Needs you tab, its badge and the Sessions chip.
    var needsYou: [NeedsYouItem] { snapshot.needsYou }

    var needsYouCount: Int { snapshot.needsYou.count }

    /// The session ids that have an item, for the Sessions "Needs you" chip.
    var needsYouSessions: Set<String> { Set(snapshot.needsYou.compactMap(\.session)) }

    /// Sends the answer behind one option of an item. Nothing is queued: with the hub away nothing is sent. The item leaves the
    /// list when the daemon's next snapshot no longer has it, so a sent answer stays on screen as "Sent" until then.
    func answer(_ item: NeedsYouItem, option index: Int) async {
        guard let client, canWrite, item.options.indices.contains(index), let answer = item.options[index].answer else { return }
        if case .sending = answerStates[item.id] { return }
        answerStates[item.id] = .sending(option: index)
        do {
            try await client.answer(answer: answer)
            answerStates[item.id] = .sent(option: index)
        } catch HubError.Failed(let kind, let message) {
            if kind == "not_found" || kind == "conflict" {
                answerStates[item.id] = .elsewhere
                await refresh()
            } else {
                answerStates[item.id] = .failed(option: index, message: message)
            }
        } catch {
            answerStates[item.id] = .failed(option: index, message: error.localizedDescription)
        }
    }

    func openTerminal(address: String, cols: UInt16, rows: UInt16, listener: TerminalListener) async throws -> Terminal {
        guard let client else { throw HubError.Failed(kind: "unavailable", message: "no hub") }
        return try await client.openTerminal(address: address, cols: cols, rows: rows, listener: listener)
    }

    func openConversation(session: String, listener: ConversationListener) async throws -> Conversation {
        guard let client else { throw HubError.Failed(kind: "unavailable", message: "no hub") }
        return try await client.openConversation(session: session, listener: listener)
    }

    /// Sends an answer that is not tied to a Needs you item, such as the chat's docked ask. Nothing is queued: with the hub away it fails.
    func send(answer: Answer) async throws {
        guard let client, canWrite else { throw HubError.Failed(kind: "unavailable", message: "the hub is not connected") }
        try await client.answer(answer: answer)
    }

    fileprivate func apply(link: LinkState) {
        self.link = link
    }

    fileprivate func apply(snapshot: Snapshot) {
        self.snapshot = snapshot
        pushedSnapshots += 1
        let ids = Set(snapshot.needsYou.map(\.id))
        answerStates = answerStates.filter { ids.contains($0.key) }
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
