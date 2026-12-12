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
    let hasHub: Bool
    private let client: HubClient?
    private let relay = HubRelay()
    private let network = NetworkWatcher()

    init(factory: Factory) {
        let client = factory(relay)
        self.client = client
        hasHub = client != nil
        snapshot = client?.snapshot() ?? Snapshot(asOfMs: 0, sessions: [], machines: [], looseTerminals: [])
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

    func openTerminal(address: String, cols: UInt16, rows: UInt16, listener: TerminalListener) async throws -> Terminal {
        guard let client else { throw HubError.Failed(kind: "unavailable", message: "no hub") }
        return try await client.openTerminal(address: address, cols: cols, rows: rows, listener: listener)
    }

    fileprivate func apply(link: LinkState) {
        self.link = link
    }

    fileprivate func apply(snapshot: Snapshot) {
        self.snapshot = snapshot
    }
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
