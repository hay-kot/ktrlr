import KtrlrCore
import SwiftUI

/// The person's devices and the one key they share, and what turns them into the hub the app shows. The poke bridge, when set,
/// wins over a saved device so `mise run ios-poke` keeps working.
@MainActor @Observable
final class DeviceManager {
    let store: DeviceStore
    /// The Add a device sheet is open.
    var isAdding = false
    /// A pairing link the system opened the app with, until Add a device takes it.
    var pairingCode: String?
    /// The person closed the changed-key sheet without removing the device; the Settings row still says why the link is shut.
    var changedKeyDismissed = false
    /// The app runs on the made-up hub in memory. Nothing of it is saved, so a relaunch starts at the first run.
    private(set) var isDemo = false
    /// The device the hub on screen was made for. A device just added is on screen before a relaunch makes it the active one.
    private var attached: UUID?
    /// Told when a device goes, so that its hub stops sending notes.
    weak var push: PushCenter?
    private let makeKeys: () throws -> KeyStore
    private var cachedKeys: KeyStore?

    init(store: DeviceStore, makeKeys: @escaping () throws -> KeyStore = { try KeyStore() }) {
        self.store = store
        self.makeKeys = makeKeys
    }

    var devices: [Device] { store.devices }

    /// The hub's name on screen.
    var hubName: String? { isDemo ? "demo-mac" : store.active?.name }

    /// The saved hub that notifications may be about. The demo and the debug bridge have none.
    var pushDevice: Device? {
        #if DEBUG
        if Poke.endpoints != nil { return nil }
        #endif
        if isDemo { return nil }
        return store.devices.first { $0.id == attached } ?? store.active
    }

    /// The demo is for a phone with no hub. A devices file that cannot be read may hold one.
    func canStartDemo(on hub: HubStore) -> Bool { !store.mayHoldDevices && !hub.hasHub }

    /// Makes no key, saves no device and keeps no cache.
    func startDemo(on hub: HubStore) {
        guard canStartDemo(on: hub) else { return }
        isDemo = true
        hub.attach(ssh: false) { Hub.demo(listener: $0) }
        hub.start()
    }

    func leaveDemo(on hub: HubStore) {
        guard isDemo else { return }
        isDemo = false
        hub.detach()
    }

    /// The device key, made on first use. It throws when the Keychain or the Secure Enclave refuses.
    func keys() throws -> KeyStore {
        if let cachedKeys { return cachedKeys }
        let made = try makeKeys()
        cachedKeys = made
        return made
    }

    /// Points `hub` at the active device. Nothing happens without one, or while the hub is the poke bridge.
    func attachActive(to hub: HubStore) {
        guard !hub.hasHub, let device = store.active, let keys = try? keys() else { return }
        attach(device, keys: keys, to: hub)
    }

    func add(_ device: Device, to hub: HubStore) throws {
        let keys = try keys()
        isDemo = false
        store.add(device)
        attach(device, keys: keys, to: hub)
        hub.start()
    }

    /// Saves the device's routes and connects again through them. The host key pin stays: it belongs to the device, not to a route.
    func setRoutes(_ routes: [DeviceRoute], of device: Device, on hub: HubStore) {
        guard !routes.isEmpty, let keys = try? keys() else { return }
        store.update(device.id) { $0.routes = routes }
        guard let saved = store.devices.first(where: { $0.id == device.id }), saved.id == store.active?.id else { return }
        attach(saved, keys: keys, to: hub)
        hub.start()
    }

    func remove(_ device: Device, from hub: HubStore) {
        hub.detach(farewell: push?.forget(device.id))
        attached = nil
        store.remove(device.id)
        PushKeyStore().delete(device.id)
        HubCache.remove(for: device.id.uuidString)
        changedKeyDismissed = false
    }

    /// Keeps what the last connection negotiated, so Settings shows the chip before the link is up again.
    func record(link: LinkState) {
        guard case .connected(let kex, let postQuantum) = link, let device = store.active else { return }
        store.update(device.id) {
            $0.kex = kex
            $0.postQuantum = postQuantum
        }
    }

    private func attach(_ device: Device, keys: KeyStore, to hub: HubStore) {
        attached = device.id
        let config = DeviceConfig(routes: device.routes.map { $0.core() }, user: device.user, name: device.name, pinnedHostKey: device.pinnedHostKey)
        hub.attach(ssh: true) { listener in
            Hub.overSsh(config: config, signer: keys, cachePath: HubCache.path(for: device.id.uuidString), listener: listener)
        }
        hub.setRouteTitles(device.routes.map(\.title))
    }
}
