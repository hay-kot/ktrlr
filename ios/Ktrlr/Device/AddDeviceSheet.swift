import KtrlrCore
import SwiftUI

/// Hosts Add a device with the app's key and hub: a failed Keychain or Secure Enclave shows its reason instead of the form.
struct AddDeviceSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.dismiss) private var dismiss
    let landed: () -> Void
    @State private var model: AddDeviceModel?
    @State private var keyError: String?

    var body: some View {
        Group {
            if let model {
                AddDeviceFlow(model: model) { _ in
                    landed()
                    dismiss()
                }
            } else if let keyError {
                ContentUnavailableView("No device key", systemImage: "key", description: Text(keyError))
            } else {
                ProgressView()
            }
        }
        .task {
            guard model == nil else { return }
            do {
                let keys = try devices.keys()
                model = AddDeviceModel(
                    keys: keys,
                    makeProbe: { config in Hub.overSsh(config: config, signer: keys, cachePath: nil, listener: SilentListener()) },
                    commit: { device in try devices.add(device, to: store) }
                )
                takePairingCode()
            } catch {
                keyError = error.plainText
            }
        }
        .onChange(of: devices.pairingCode) { _, _ in takePairingCode() }
        .onChange(of: model?.phase) { _, _ in takePairingCode() }
    }

    private func takePairingCode() {
        // A link that arrives while a connect runs waits for the outcome. One that arrives as the device is added stays for the next sheet.
        guard let model, model.phase != .connecting, model.phase != .added, let code = devices.pairingCode else { return }
        devices.pairingCode = nil
        model.apply(code: code, from: .link)
    }
}

/// The listener of a hub that only connects once to see whether the hub lets the phone in.
final class SilentListener: HubListener, @unchecked Sendable {
    func onLink(link: LinkState) {}
    func onSnapshot(snapshot: Snapshot) {}
    func onUnread() {}
}
