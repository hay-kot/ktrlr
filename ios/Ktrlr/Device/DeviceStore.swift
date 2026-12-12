import Foundation

/// A hub the person added. The private key is not here: it stays in `KeyStore`.
struct Device: Codable, Equatable, Identifiable {
    var id = UUID()
    var name: String
    var host: String
    var port: UInt16 = 22
    var user: String
    /// OpenSSH `type base64` of the hub's host key, pinned when the person trusted it.
    var pinnedHostKey: String?
    /// The key exchange the last connection used, for the Settings chip before the link is up again.
    var kex: String?
    var postQuantum: Bool?

    /// How the hub is named on screen: `user@host`, with the port when it is not 22.
    var address: String {
        port == 22 ? "\(user)@\(host)" : "\(user)@\(host):\(port)"
    }
}

/// The devices the person added, kept in one JSON file with complete file protection. One is active for now.
@MainActor @Observable
final class DeviceStore {
    private(set) var devices: [Device]
    private let url: URL

    init(url: URL) {
        self.url = url
        devices = (try? JSONDecoder().decode([Device].self, from: Data(contentsOf: url))) ?? []
    }

    nonisolated static var standardURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("devices.json")
    }

    var active: Device? { devices.first }

    func add(_ device: Device) {
        devices.append(device)
        save()
    }

    func remove(_ id: Device.ID) {
        devices.removeAll { $0.id == id }
        save()
    }

    func update(_ id: Device.ID, _ change: (inout Device) -> Void) {
        guard let at = devices.firstIndex(where: { $0.id == id }) else { return }
        var changed = devices[at]
        change(&changed)
        guard changed != devices[at] else { return }
        devices[at] = changed
        save()
    }

    private func save() {
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try JSONEncoder().encode(devices).write(to: url, options: [.atomic, .completeFileProtection])
        } catch {
            // A device that cannot be saved is still used until the app quits; the next launch asks again.
            NSLog("ktrlr: cannot save devices: \(error.localizedDescription)")
        }
    }
}
