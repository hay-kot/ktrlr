import KtrlrCore
import SwiftUI

/// The host key before it is pinned: the fingerprint ssh would print, its type, and the key exchange once a link negotiated one.
/// After a code the fingerprint is the code's own, and a line says how the code got here.
struct TrustStep: View {
    @Environment(\.theme) private var theme
    let name: String
    let host: String
    let fingerprint: String
    let algorithm: String
    let exchange: (name: String, postQuantum: Bool)?
    /// Nil when the hub itself offered the key.
    let source: AddDeviceModel.CodeSource?

    var body: some View {
        List {
            Section {
                Text(place).font(.body.weight(.medium))
                VStack(alignment: .leading, spacing: 4) {
                    Text("Fingerprint").font(.caption).foregroundStyle(theme.color("muted"))
                    Text(fingerprint)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("trust-fingerprint")
                }
                LabeledContent("Key type", value: algorithm)
                if let exchange {
                    LabeledContent("Key exchange") {
                        VStack(alignment: .trailing, spacing: 4) {
                            KexChip(postQuantum: exchange.postQuantum)
                            Text(exchange.name).font(.caption.monospaced()).foregroundStyle(theme.color("muted"))
                        }
                    }
                }
            } footer: {
                VStack(alignment: .leading, spacing: 8) {
                    if let source {
                        Label(source.keyNote, systemImage: source.needsCheck ? "link" : "checkmark.circle.fill")
                            .foregroundStyle(theme.color(source.needsCheck ? "foreground" : "alert_tip"))
                            .accessibilityIdentifier("trust-from-code")
                    }
                    if source?.needsCheck ?? true {
                        Text("Check that this fingerprint is the hub's: `ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub` on the hub prints it.")
                    }
                    Text("Ktrlr remembers this key. If the hub ever offers another one, the connection stops.")
                }
            }
            .themedRows()
        }
        .themedList()
    }

    private var place: String {
        let name = name.trimmingCharacters(in: .whitespaces)
        return name.isEmpty || name == host ? host : "\(name), \(host)"
    }
}

/// What a changed host key says. Nothing in it connects.
struct ChangedKeyBody: View {
    @Environment(\.theme) private var theme
    let name: String
    let pinned: String
    let offered: HostKey

    var body: some View {
        List {
            Section {
                Label("\(name) now offers a different key than the one you trusted.", systemImage: "exclamationmark.triangle.fill")
                    .font(.body.weight(.medium))
                    .foregroundStyle(theme.color("alert_caution"))
                Text("It may have been reinstalled, or someone may be in between. Ktrlr sent nothing to it.")
            }
            .themedRows()
            Section("Trusted") {
                Text(HostKeyFingerprint.sha256(openssh: pinned) ?? "unknown")
                    .font(.callout.monospaced())
                    .textSelection(.enabled)
                    .accessibilityIdentifier("changed-pinned")
            }
            .themedRows()
            Section {
                Text(offered.sha256)
                    .font(.callout.monospaced())
                    .textSelection(.enabled)
                    .accessibilityIdentifier("changed-offered")
            } header: {
                Text("Offered now")
            } footer: {
                Text("To use this hub again, remove it, check the new fingerprint on the hub, and add it again.")
            }
            .themedRows()
        }
        .themedList()
    }
}

/// The hub of a saved device offers another host key than the one trusted. It opens over any screen, and the only ways on are to
/// close it or to remove the device.
struct ChangedKeySheet: View {
    @Environment(\.theme) private var theme
    let name: String
    let pinned: String
    let offered: HostKey
    let remove: () -> Void
    let cancel: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            SheetTitle(title: "Host key changed", closeIdentifier: "changed-close", close: cancel)
            ChangedKeyBody(name: name, pinned: pinned, offered: offered)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SheetFooter(
                cancel: "Close", cancelIdentifier: "changed-cancel",
                primary: SheetPrimary(title: "Remove device", isDanger: true, identifier: "changed-remove", run: remove), dismiss: cancel)
        }
        .background(theme.color("background"))
        .presentationBackground(theme.color("background"))
        .interactiveDismissDisabled()
        .presentationDetents([.large])
    }
}
