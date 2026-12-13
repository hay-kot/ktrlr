import SwiftUI

/// The top of Add a device: fill the form from the pairing code the desktop shows, by camera or from the clipboard.
struct PairingCodeSection: View {
    let error: String?
    /// Nil on a device with no camera, which then offers only Paste.
    let scan: (() -> Void)?
    let apply: (String) -> Void

    var body: some View {
        Section {
            if let scan {
                Button(action: scan) {
                    Label("Scan a code", systemImage: "qrcode.viewfinder")
                }
                .accessibilityIdentifier("add-device-scan")
            }
            LabeledContent {
                // The system's paste button reads the clipboard without the "allow paste" prompt.
                PasteButton(payloadType: String.self) { strings in
                    if let code = strings.first { apply(code) }
                }
                .labelStyle(.titleOnly)
                .accessibilityIdentifier("add-device-paste")
            } label: {
                Label("Paste a link", systemImage: "link")
            }
        } header: {
            Text("Pairing code")
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                Text("A pairing code from the desktop fills in the hub's address and its host key.")
                if let error {
                    Text(error)
                        .foregroundStyle(.primary)
                        .accessibilityIdentifier("add-device-code-error")
                }
            }
        }
        .themedRows()
    }
}
