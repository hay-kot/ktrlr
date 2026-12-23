import Foundation

/// A hub the person added. The private key is not here: it stays in `KeyStore`.
struct Device: Codable, Equatable, Identifiable {
    var id = UUID()
    var name: String
    var user: String
    /// The addresses of the hub, in the order they are tried. One is enough. They all share the one pinned host key.
    var routes: [DeviceRoute]
    /// OpenSSH `type base64` of the hub's host key, pinned when the person trusted it.
    var pinnedHostKey: String?
    /// The key exchange the last connection used, for the Settings chip before the link is up again.
    var kex: String?
    var postQuantum: Bool?

    init(id: UUID = UUID(), name: String, user: String, routes: [DeviceRoute], pinnedHostKey: String? = nil, kex: String? = nil, postQuantum: Bool? = nil) {
        self.id = id
        self.name = name
        self.user = user
        self.routes = routes
        self.pinnedHostKey = pinnedHostKey
        self.kex = kex
        self.postQuantum = postQuantum
    }

    /// A device with one address that every network may use.
    init(name: String, host: String, port: UInt16 = 22, user: String, pinnedHostKey: String? = nil, kex: String? = nil, postQuantum: Bool? = nil) {
        self.init(name: name, user: user, routes: [DeviceRoute(host: host, port: port)], pinnedHostKey: pinnedHostKey, kex: kex, postQuantum: postQuantum)
    }

    private enum Keys: String, CodingKey {
        case id, name, user, routes, pinnedHostKey, kex, postQuantum
        /// A device saved before routes had one address in these.
        case host, port
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        id = try values.decode(UUID.self, forKey: .id)
        name = try values.decode(String.self, forKey: .name)
        user = try values.decode(String.self, forKey: .user)
        if let routes = try values.decodeIfPresent([DeviceRoute].self, forKey: .routes) {
            self.routes = routes
        } else {
            // Before routes a device was one address that was always used, which is what "any other network" does with no Wi-Fi rule.
            let host = try values.decode(String.self, forKey: .host)
            let port = try values.decodeIfPresent(UInt16.self, forKey: .port) ?? 22
            routes = [DeviceRoute(host: host, port: port)]
        }
        pinnedHostKey = try values.decodeIfPresent(String.self, forKey: .pinnedHostKey)
        kex = try values.decodeIfPresent(String.self, forKey: .kex)
        postQuantum = try values.decodeIfPresent(Bool.self, forKey: .postQuantum)
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: Keys.self)
        try values.encode(id, forKey: .id)
        try values.encode(name, forKey: .name)
        try values.encode(user, forKey: .user)
        try values.encode(routes, forKey: .routes)
        try values.encodeIfPresent(pinnedHostKey, forKey: .pinnedHostKey)
        try values.encodeIfPresent(kex, forKey: .kex)
        try values.encodeIfPresent(postQuantum, forKey: .postQuantum)
    }

    /// How the hub is named on screen: `user@host` of the route in use, or of the first one, with the port when it is not 22.
    func address(route index: Int? = nil) -> String {
        guard let route = index.flatMap({ routes.indices.contains($0) ? routes[$0] : nil }) ?? routes.first else { return user }
        return route.address(defaultUser: user)
    }

    var address: String { address(route: nil) }
}

/// The devices the person added, kept in one JSON file with complete file protection. One is active for now.
@MainActor @Observable
final class DeviceStore {
    private(set) var devices: [Device]
    private var isUnreadable: Bool
    private let url: URL

    init(url: URL) {
        self.url = url
        let saved = try? JSONDecoder().decode([Device].self, from: Data(contentsOf: url))
        devices = saved ?? []
        isUnreadable = saved == nil && FileManager.default.fileExists(atPath: url.path)
    }

    /// What the app lock asks. A file that is there and cannot be read may hold a hub, so it counts as one: the lock must not open
    /// because a read failed.
    var mayHoldDevices: Bool { !devices.isEmpty || isUnreadable }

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
            isUnreadable = false
        } catch {
            // A device that cannot be saved is still used until the app quits; the next launch asks again.
            NSLog("ktrlr: cannot save devices: \(error.localizedDescription)")
        }
    }
}
