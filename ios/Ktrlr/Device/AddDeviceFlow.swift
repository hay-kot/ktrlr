import KtrlrCore
import SwiftUI

/// Add a device: where the hub is, this iPhone's key to put on it, then Connect. The host key is trusted on first use in a sheet.
struct AddDeviceFlow: View {
    @Environment(\.dismiss) private var dismiss
    @State private var model: AddDeviceModel
    private let added: (Device) -> Void

    private enum Field { case name, user }
    @FocusState private var focus: Field?
    @State private var scanning = false

    init(model: AddDeviceModel, added: @escaping (Device) -> Void) {
        _model = State(initialValue: model)
        self.added = added
    }

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            Form {
                PairingCodeSection(error: model.codeError, scan: CodeScanner.hasCamera ? { scanning = true } : nil) { model.apply(code: $0) }
                Section {
                    LabeledField(title: "Name", text: $model.name, prompt: "Studio", identifier: "add-device-name")
                        .focused($focus, equals: .name)
                        .submitLabel(.next)
                    LabeledField(title: "User", text: $model.user, prompt: "your login on the hub", kind: .literal, identifier: "add-device-user")
                        .focused($focus, equals: .user)
                        .submitLabel(.done)
                } header: {
                    Text("The hub")
                } footer: {
                    Text("The machine that runs ktrl and reaches your other machines.")
                }
                .themedRows()
                addressSections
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
                KeyCard(keys: model.keys)
                connectSection
            }
            .themedList()
            .navigationTitle("Add a device")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("add-device-cancel")
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .onSubmit { focus = nil }
            .sheet(isPresented: $scanning) {
                CodeScannerSheet { code in
                    scanning = false
                    model.apply(code: code)
                }
            }
            .sheet(item: trustOffer) { offer in
                TrustSheet(host: model.host.trimmingCharacters(in: .whitespaces), offer: offer) {
                    Task { await model.trust(offer) }
                } cancel: {
                    model.backToForm()
                }
            }
            .sheet(isPresented: changedKey) {
                if case .changed(let pinned, let offered) = model.phase {
                    ChangedKeySheet(name: model.host, pinned: pinned, offered: offered, remove: nil) {
                        model.backToForm()
                    }
                }
            }
            .onChange(of: model.phase) { _, phase in
                if phase == .added, let device = addedDevice { added(device) }
            }
        }
    }

    @ViewBuilder
    private var addressSections: some View {
        @Bindable var model = model
        if let second = model.second {
            let draft = Binding(get: { second }, set: { model.second = $0 })
            AddressSection(
                title: sectionTitle(model.primaryRouteName, fallback: "First address"), name: $model.primaryRouteName, host: $model.host,
                portText: $model.portText, rule: $model.primaryRule, namePrompt: "Home Wi-Fi",
                ids: AddressIDs(name: "add-device-first-name", host: "add-device-host", port: "add-device-port", rulePrefix: "add-device-first"))
            AddressSection(
                title: sectionTitle(second.name, fallback: "Second address"), name: draft.name, host: draft.host, portText: draft.portText,
                rule: draft.rule, namePrompt: "Away",
                ids: AddressIDs(name: "add-device-second-name", host: "add-device-second-host", port: "add-device-second-port", rulePrefix: "add-device-second"))
            Section {
                Button("Remove the second address", role: .destructive) { model.removeSecondAddress() }
                    .accessibilityIdentifier("add-device-remove-second-route")
            }
            .themedRows()
        } else {
            AddressSection(
                title: "Address", name: nil, host: $model.host, portText: $model.portText,
                ids: AddressIDs(name: "", host: "add-device-host", port: "add-device-port", rulePrefix: ""),
                singleFooter: "The app uses this address on every network.")
            Section {
                Button {
                    model.addSecondAddress()
                } label: {
                    Label("Add a second address", systemImage: "plus.circle")
                }
                .accessibilityIdentifier("add-device-second-route")
            } footer: {
                Text("For a hub with more than one address, such as one at home and one for away: the app picks the address that fits the network it is on, and does not dial the others.")
            }
            .themedRows()
        }
    }

    private func sectionTitle(_ typed: String, fallback: String) -> String {
        let name = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        return name.isEmpty ? fallback : name
    }

    private var addedDevice: Device? {
        model.lastAdded
    }

    @ViewBuilder
    private var connectSection: some View {
        Section {
            Button {
                focus = nil
                Task { await model.connect() }
            } label: {
                HStack {
                    Text(connectTitle).fontWeight(.semibold)
                    Spacer()
                    if model.phase == .connecting { ProgressView() }
                }
            }
            .disabled(!model.canConnect)
            .accessibilityIdentifier("add-device-connect")
        } footer: {
            status
        }
        .themedRows()
    }

    private var connectTitle: String {
        switch model.phase {
        case .connecting: "Connecting..."
        case .failed: "Try again"
        default: "Connect"
        }
    }

    @ViewBuilder
    private var status: some View {
        if case .failed(let failure) = model.phase {
            VStack(alignment: .leading, spacing: 4) {
                switch failure {
                case .keyRefused:
                    Text("This iPhone's key is not on the hub yet").fontWeight(.semibold)
                    Text("Add the key with the command above, then try again.")
                case .message(let message):
                    Text("Could not connect").fontWeight(.semibold)
                    Text(message)
                }
            }
            .foregroundStyle(.primary)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("add-device-status")
        }
    }

    private var trustOffer: Binding<AddDeviceModel.TrustOffer?> {
        Binding {
            if case .trust(let offer) = model.phase { offer } else { nil }
        } set: { offer in
            if offer == nil, case .trust = model.phase { model.backToForm() }
        }
    }

    private var changedKey: Binding<Bool> {
        Binding {
            if case .changed = model.phase { true } else { false }
        } set: { shown in
            if !shown, case .changed = model.phase { model.backToForm() }
        }
    }
}
