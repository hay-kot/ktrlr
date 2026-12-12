import Network

/// Calls `onChange` when the device's network changes (Wi-Fi to cellular, a link coming or going), not for the first path.
final class NetworkWatcher: @unchecked Sendable {
    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "app.ktrlr.network")
    private var last: String?

    func start(onChange: @escaping @Sendable () -> Void) {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            let signature = "\(path.status)-\(path.availableInterfaces.map(\.name).sorted())"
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
