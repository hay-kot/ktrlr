import KtrlrCore
import SwiftUI

/// Add a device, one sheet that changes its content: the three ways in, the camera, the form, the host key to trust, this iPhone's
/// key when the hub does not know it yet, and a host key that differs. `AddDeviceModel.screen` says which one shows.
struct AddDeviceFlow: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme
    @State private var model: AddDeviceModel
    private let added: (Device) -> Void

    private enum Field { case name, user }
    @FocusState private var focus: Field?

    init(model: AddDeviceModel, added: @escaping (Device) -> Void) {
        _model = State(initialValue: model)
        self.added = added
    }

    var body: some View {
        VStack(spacing: 0) {
            SheetTitle(title: title, back: canGoBack ? { model.back() } : nil, closeIdentifier: "add-device-close", canClose: model.phase != .connecting) { dismiss() }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { footer }
        .background(theme.color("background"))
        .presentationBackground(theme.color("background"))
        .interactiveDismissDisabled(model.phase == .connecting)
        .onChange(of: model.phase) { _, phase in
            if phase == .added, let device = model.lastAdded { added(device) }
        }
    }

    private var title: String {
        switch model.screen {
        case .ways: "Add a device"
        case .scan: "Scan the code"
        case .form: "Enter it by hand"
        case .code, .trust: "Trust this hub?"
        case .key: "This iPhone's key"
        case .changed: "Host key changed"
        }
    }

    private var canGoBack: Bool {
        guard model.phase != .connecting else { return false }
        switch model.screen {
        case .scan, .form, .code, .key: return true
        case .ways, .trust, .changed: return false
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.screen {
        case .ways:
            WaysStep(error: model.codeError, scan: CodeScanner.hasCamera ? { model.show(.scan) } : nil, byHand: { model.show(.form) }) { model.apply(code: $0, from: .pasted) }
        case .scan:
            ScanStep { model.apply(code: $0, from: .scanned) }
        case .form:
            form
        case .code(let offer):
            TrustStep(name: offer.name, host: offer.host, fingerprint: offer.fingerprint, algorithm: offer.algorithm, exchange: nil, source: offer.source)
        case .trust(let offer):
            TrustStep(
                name: model.name, host: model.host.trimmingCharacters(in: .whitespaces), fingerprint: offer.hostKey.sha256, algorithm: offer.hostKey.algorithm,
                exchange: (offer.kex, offer.postQuantum), source: nil)
        case .key:
            List {
                Section {
                    Text("The hub does not know this iPhone yet. Run this on the hub, as the user \(model.user.trimmingCharacters(in: .whitespaces)). Then try again.")
                        .accessibilityIdentifier("add-device-status")
                }
                .themedRows()
                KeyCard(keys: model.keys)
            }
            .themedList()
        case .changed(let pinned, let offered):
            ChangedKeyBody(name: model.displayName, pinned: pinned, offered: offered)
        }
    }

    @ViewBuilder
    private var footer: some View {
        let isConnecting = model.phase == .connecting
        switch model.screen {
        case .ways, .scan:
            SheetFooter(cancel: "Cancel", cancelIdentifier: "add-device-cancel") { dismiss() }
        case .form:
            let title = if case .failed = model.phase { "Try again" } else { "Connect" }
            SheetFooter(
                cancel: "Cancel", canCancel: !isConnecting, cancelIdentifier: "add-device-cancel",
                primary: SheetPrimary(title: title, isWorking: isConnecting, isEnabled: model.canConnect, identifier: "add-device-connect") {
                    focus = nil
                    Task { await model.connect() }
                }
            ) { dismiss() }
        case .code:
            SheetFooter(
                cancel: "Cancel", canCancel: !isConnecting, cancelIdentifier: "trust-cancel",
                primary: SheetPrimary(title: "Trust and connect", isWorking: isConnecting, isEnabled: model.canConnect, identifier: "trust-confirm") {
                    Task { await model.connect() }
                }
            ) { model.show(.ways) }
        case .trust(let offer):
            SheetFooter(
                cancel: "Cancel", canCancel: !isConnecting, cancelIdentifier: "trust-cancel",
                primary: SheetPrimary(title: "Trust and connect", isWorking: isConnecting, identifier: "trust-confirm") {
                    Task { await model.trust(offer) }
                }
            ) { model.backToForm() }
        case .key:
            SheetFooter(
                cancel: "Cancel", canCancel: !isConnecting, cancelIdentifier: "add-device-cancel",
                primary: SheetPrimary(title: "Try again", isWorking: isConnecting, identifier: "add-device-connect") {
                    Task { await model.connect() }
                }
            ) { dismiss() }
        case .changed:
            SheetFooter(cancel: "Close", cancelIdentifier: "changed-cancel") { model.backToForm() }
        }
    }

    private var form: some View {
        @Bindable var model = model
        return Form {
            if let second = model.second {
                let draft = Binding(get: { second }, set: { model.second = $0 })
                Section {
                    nameAndUser
                } header: {
                    Text("The hub")
                }
                .themedRows()
                AddressSection(
                    title: sectionTitle(model.primaryRouteName, fallback: "First address"), name: $model.primaryRouteName, host: $model.host,
                    portText: $model.portText, rule: $model.primaryRule, namePrompt: "Home Wi-Fi",
                    ids: AddressIDs(name: "add-device-first-name", host: "add-device-host", port: "add-device-port", rulePrefix: "add-device-first"))
                AddressSection(
                    title: sectionTitle(second.name, fallback: "Second address"), name: draft.name, host: draft.host, portText: draft.portText,
                    rule: draft.rule, namePrompt: "Away",
                    ids: AddressIDs(name: "add-device-second-name", host: "add-device-second-host", port: "add-device-second-port", rulePrefix: "add-device-second"))
                Section {
                    Button("Remove the second address") { model.removeSecondAddress() }
                        .foregroundStyle(theme.color("danger"))
                        .accessibilityIdentifier("add-device-remove-second-route")
                }
                .themedRows()
            } else {
                Section {
                    nameAndUser
                    LabeledField(title: "Host", text: $model.host, prompt: "studio.example.net", kind: .host, identifier: "add-device-host")
                    LabeledField(title: "Port", text: $model.portText, kind: .number, identifier: "add-device-port")
                    Button {
                        model.addSecondAddress()
                    } label: {
                        Label("Add a second address", systemImage: "plus")
                    }
                    .accessibilityIdentifier("add-device-second-route")
                } footer: {
                    Text("The hub is the computer that runs ktrl. A second address is for a hub you reach one way at home and another way when you are away.")
                }
                .themedRows()
            }
            if let fingerprint = model.codeFingerprint {
                Section {
                    Text(fingerprint)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                        .accessibilityIdentifier("add-device-code-fingerprint")
                } header: {
                    Text("Host key")
                } footer: {
                    Text("From the pairing code. Ktrlr connects only to a hub that offers this key.")
                }
                .themedRows()
            }
            if case .failed(.message(let message)) = model.phase {
                Section {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Could not connect").fontWeight(.semibold)
                        Text(message)
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("add-device-status")
                }
                .themedRows()
            }
        }
        .themedList()
        .scrollDismissesKeyboard(.interactively)
        .onSubmit { focus = nil }
        .disabled(model.phase == .connecting)
    }

    @ViewBuilder
    private var nameAndUser: some View {
        @Bindable var model = model
        LabeledField(title: "Name", text: $model.name, prompt: "Studio", identifier: "add-device-name")
            .focused($focus, equals: .name)
            .submitLabel(.next)
        LabeledField(title: "User", text: $model.user, prompt: "your login on the hub", kind: .literal, identifier: "add-device-user")
            .focused($focus, equals: .user)
            .submitLabel(.done)
    }

    private func sectionTitle(_ typed: String, fallback: String) -> String {
        let name = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? fallback : name
    }
}

/// The three ways to name the hub. Scan leads, since the code also carries the host key.
private struct WaysStep: View {
    @Environment(\.theme) private var theme
    let error: String?
    /// Nil on a device with no camera.
    let scan: (() -> Void)?
    let byHand: () -> Void
    let apply: (String) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text("On the computer, open **Settings > Machines** in ktrlr and click **Pair a phone**. It shows a code.")
                    .foregroundStyle(theme.color("foreground"))
                if let error {
                    Text(error)
                        .foregroundStyle(theme.color("danger"))
                        .accessibilityIdentifier("add-device-code-error")
                }
                VStack(spacing: 10) {
                    if let scan {
                        Button(action: scan) {
                            Label("Scan the code", systemImage: "qrcode.viewfinder")
                                .fontWeight(.semibold)
                                .foregroundStyle(theme.color("accent_foreground"))
                                .frame(maxWidth: .infinity, minHeight: 50)
                                .background(theme.color("accent"), in: shape)
                                .contentShape(shape)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("add-device-scan")
                    }
                    PasteLinkRow(title: "Paste the link", apply: apply)
                    Button(action: byHand) {
                        Text("Enter it by hand")
                            .foregroundStyle(theme.color("accent"))
                            .frame(maxWidth: .infinity, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("add-device-by-hand")
                }
                Text("The code holds the address and the host key of the hub. It holds no password.")
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 10, style: .continuous) }
}

/// Takes a pairing link from the clipboard.
struct PasteLinkRow: View {
    @Environment(\.theme) private var theme
    let title: String
    let apply: (String) -> Void

    var body: some View {
        HStack(spacing: 10) {
            Label(title, systemImage: "link")
                .foregroundStyle(theme.color("foreground"))
            Spacer(minLength: 8)
            // The system's paste button reads the clipboard without the "allow paste" prompt.
            PasteButton(payloadType: String.self) { strings in
                if let code = strings.first { apply(code) }
            }
            .labelStyle(.titleOnly)
            .tint(theme.color("dim"))
            .accessibilityIdentifier("add-device-paste")
        }
        .padding(.horizontal, 14)
        .frame(minHeight: 50)
        .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }
}
