import KtrlrCore
import SwiftUI

/// Add a device: where the hub is, this iPhone's key to put on it, then Connect. The host key is trusted on first use in a sheet.
struct AddDeviceFlow: View {
    @Environment(\.dismiss) private var dismiss
    @State private var model: AddDeviceModel
    private let added: (Device) -> Void

    private enum Field { case name, host, port, user }
    @FocusState private var focus: Field?

    init(model: AddDeviceModel, added: @escaping (Device) -> Void) {
        _model = State(initialValue: model)
        self.added = added
    }

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $model.name, prompt: Text("Studio"))
                        .focused($focus, equals: .name)
                        .submitLabel(.next)
                        .accessibilityIdentifier("add-device-name")
                    TextField("Host", text: $model.host, prompt: Text("studio.example.net"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .focused($focus, equals: .host)
                        .accessibilityIdentifier("add-device-host")
                    TextField("Port", text: $model.portText)
                        .keyboardType(.numberPad)
                        .focused($focus, equals: .port)
                        .accessibilityIdentifier("add-device-port")
                    TextField("User", text: $model.user, prompt: Text("your login on the hub"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($focus, equals: .user)
                        .submitLabel(.done)
                        .accessibilityIdentifier("add-device-user")
                } header: {
                    Text("The hub")
                } footer: {
                    Text("The machine that runs ktrl and reaches your other machines. A Tailscale name works like any other host.")
                }
                .themedRows()
                secondAddressSection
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
    private var secondAddressSection: some View {
        @Bindable var model = model
        Section {
            if model.second == nil {
                Button {
                    model.addSecondAddress()
                } label: {
                    Label("Add a second address", systemImage: "plus.circle")
                }
                .accessibilityIdentifier("add-device-second-route")
            } else {
                TextField("First address name", text: $model.primaryRouteName, prompt: Text("Home Wi-Fi"))
                    .accessibilityIdentifier("add-device-first-name")
                RuleEditor(rule: $model.primaryRule, idPrefix: "add-device-first")
                if let second = model.second {
                    let draft = Binding(get: { second }, set: { model.second = $0 })
                    TextField("Second address name", text: draft.name, prompt: Text("Tailscale"))
                        .accessibilityIdentifier("add-device-second-name")
                    TextField("Second host", text: draft.host, prompt: Text("studio.tail1234.ts.net"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .accessibilityIdentifier("add-device-second-host")
                    TextField("Second port", text: draft.portText)
                        .keyboardType(.numberPad)
                        .accessibilityIdentifier("add-device-second-port")
                    RuleEditor(rule: draft.rule, idPrefix: "add-device-second")
                }
                Button("Remove the second address", role: .destructive) { model.removeSecondAddress() }
                    .accessibilityIdentifier("add-device-remove-second-route")
            }
        } header: {
            Text("Other networks")
        } footer: {
            Text("A hub with a home address and a Tailscale name: the app picks the address that fits the network it is on, and does not dial the others.")
        }
        .themedRows()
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
