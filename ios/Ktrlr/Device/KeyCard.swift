import SwiftUI

/// This iPhone's public key and the command that puts it on the hub, with Copy and Share. The Add a device form and the device's key
/// screen in Settings both show it.
struct KeyCard: View {
    let keys: KeyStore
    @State private var copied: Copied?

    private enum Copied { case key, command }

    var body: some View {
        Section {
            Text(keys.authorizedKeysLine)
                .font(.caption.monospaced())
                .textSelection(.enabled)
                .accessibilityIdentifier("device-key-line")
            Button {
                copy(keys.authorizedKeysLine, as: .key)
            } label: {
                Label(copied == .key ? "Copied" : "Copy key", systemImage: copied == .key ? "checkmark" : "doc.on.doc")
            }
            .accessibilityIdentifier("copy-key")
            ShareLink(item: keys.authorizedKeysLine) {
                Label("Share key", systemImage: "square.and.arrow.up")
            }
            .accessibilityIdentifier("share-key")
        } header: {
            Text("This iPhone's key")
        } footer: {
            Text("The hub lets this iPhone in when its authorized_keys has this line. The key is made on this iPhone (\(keys.kindDescription)). Its private half never leaves it.")
        }
        .themedRows()
        Section {
            Text(keys.addCommand)
                .font(.caption.monospaced())
                .textSelection(.enabled)
                .accessibilityIdentifier("device-key-command")
            Button {
                copy(keys.addCommand, as: .command)
            } label: {
                Label(copied == .command ? "Copied" : "Copy command", systemImage: copied == .command ? "checkmark" : "terminal")
            }
            .accessibilityIdentifier("copy-command")
        } header: {
            Text("Add it on the hub")
        } footer: {
            Text("Run this in a shell on the hub, as the user you connect with. A hub that signs you in another way, such as Tailscale SSH, needs no key.")
        }
        .themedRows()
    }

    private func copy(_ text: String, as kind: Copied) {
        UIPasteboard.general.string = text
        copied = kind
        Task {
            try? await Task.sleep(for: .seconds(2))
            if copied == kind { copied = nil }
        }
    }
}

/// The key of a saved device, reached from its Settings row.
struct DeviceKeyScreen: View {
    @Environment(DeviceManager.self) private var devices

    var body: some View {
        List {
            if let keys = try? devices.keys() {
                KeyCard(keys: keys)
            } else {
                ContentUnavailableView("No key", systemImage: "key", description: Text("This iPhone could not make or read its key."))
            }
        }
        .themedList()
        .navigationTitle("This iPhone's key")
        .navigationBarTitleDisplayMode(.inline)
    }
}
