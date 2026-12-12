import Foundation
import Network

/// What kind of network the phone is on, as far as the path says.
enum PathKind: Equatable, Sendable {
    case wifi, cellular, wired, offline

    init(_ path: NWPath) {
        if path.status != .satisfied {
            self = .offline
        } else if path.usesInterfaceType(.wifi) {
            self = .wifi
        } else if path.usesInterfaceType(.cellular) {
            self = .cellular
        } else {
            self = .wired
        }
    }
}

/// Calls `onChange` when the device's network changes (Wi-Fi to cellular, a link coming or going), not for the first path.
final class NetworkWatcher: @unchecked Sendable {
    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "app.ktrlr.network")
    private let lock = NSLock()
    private var last: String?
    private var latest: PathKind?

    /// The kind of the last path the monitor reported. Nil before the first one, when the caller should assume nothing.
    var kind: PathKind? {
        lock.withLock { latest }
    }

    func start(onChange: @escaping @Sendable () -> Void) {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            let signature = "\(path.status)-\(path.availableInterfaces.map(\.name).sorted())"
            lock.withLock { latest = PathKind(path) }
            defer { last = signature }
            if last != nil, last != signature {
                onChange()
            }
        }
        monitor.start(queue: queue)
    }

    func stop() {
        monitor.cancel()
    }
}
