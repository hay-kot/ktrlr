import KtrlrCore
import SwiftUI

/// First use of a host key: the fingerprint ssh would print, and the key exchange the link negotiated. Trust pins it.
struct TrustSheet: View {
    let host: String
    let offer: AddDeviceModel.TrustOffer
    let trust: () -> Void
    let cancel: () -> Void

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Text("\(host) has not been seen before. Check that this fingerprint is the hub's: `ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub` on the hub prints it.")
                        .font(.subheadline)
                }
                .themedRows()
                Section("Host key") {
                    LabeledContent("Type", value: offer.hostKey.algorithm)
                    Text(offer.hostKey.sha256)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("trust-fingerprint")
                }
                .themedRows()
                Section("Key exchange") {
                    HStack {
                        Text(offer.kex).font(.callout.monospaced())
                        Spacer()
                        KexChip(postQuantum: offer.postQuantum)
                    }
                }
                .themedRows()
                Section {
                    Button("Trust and connect", action: trust)
                        .fontWeight(.semibold)
                        .accessibilityIdentifier("trust-confirm")
                    Button("Cancel", role: .cancel, action: cancel)
                        .accessibilityIdentifier("trust-cancel")
                } footer: {
                    Text("Ktrlr remembers this key. If the hub ever offers another, the connection stops.")
                }
                .themedRows()
            }
            .themedList()
            .navigationTitle("Trust this hub?")
            .navigationBarTitleDisplayMode(.inline)
        }
        .presentationDetents([.large])
        .accessibilityIdentifier("trust-sheet")
    }
}

/// The hub offers another host key than the one trusted. There is no way past it from here: the person removes the device, or leaves.
struct ChangedKeySheet: View {
    @Environment(\.theme) private var theme
    let name: String
    let pinned: String
    let offered: HostKey
    /// Nil where there is no saved device to remove (Add a device).
    let remove: (() -> Void)?
    let cancel: () -> Void

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Label("The host key of \(name) changed", systemImage: "exclamationmark.triangle.fill")
                        .font(.headline)
                        .foregroundStyle(theme.color("alert_caution"))
                    Text("The hub now offers a different key than the one you trusted. The hub may have been reinstalled, or someone may be intercepting the connection. Ktrlr sent nothing to it.")
                        .font(.subheadline)
                }
                .themedRows()
                Section("Trusted key") {
                    Text(HostKeyFingerprint.sha256(openssh: pinned) ?? "unknown")
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("changed-pinned")
                }
                .themedRows()
                Section("Key it offers now") {
                    Text(offered.sha256)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("changed-offered")
                }
                .themedRows()
                Section {
                    if let remove {
                        Button("Remove device", role: .destructive, action: remove)
                            .accessibilityIdentifier("changed-remove")
                    }
                    Button("Cancel", role: .cancel, action: cancel)
                        .accessibilityIdentifier("changed-cancel")
                } footer: {
                    Text("To use this hub again, remove the device and add it again, and check the new fingerprint on the hub first.")
                }
                .themedRows()
            }
            .themedList()
            .navigationTitle("Host key changed")
            .navigationBarTitleDisplayMode(.inline)
        }
        .interactiveDismissDisabled()
        .presentationDetents([.large])
        .accessibilityIdentifier("changed-key-sheet")
    }
}
