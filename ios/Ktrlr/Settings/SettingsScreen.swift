import KtrlrCore
import SwiftUI

struct SettingsScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(AppLock.self) private var lock
    @State private var removing: Device?
    #if DEBUG
    @State private var debugSSID = ""
    #endif

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Settings") { PageMark() }
            list
        }
        .noNavigationBar()
        .navigationTitle("Settings")
        .confirmationDialog("Remove \(removing?.name ?? "this device")?", isPresented: removingShown, titleVisibility: .visible, presenting: removing) { device in
            Button("Remove", role: .destructive) { devices.remove(device, from: store) }
                .accessibilityIdentifier("settings-remove-confirm")
        } message: { _ in
            Text("This iPhone forgets the hub and its host key. The key stays in the hub's authorized_keys until you delete it there.")
        }
    }

    private var list: some View {
        @Bindable var lock = lock
        return List {
            if devices.devices.isEmpty {
                emptySection
            } else {
                ForEach(devices.devices) { device in
                    Section {
                        DeviceRow(device: device)
                        NavigationLink {
                            RoutesScreen(deviceID: device.id)
                        } label: {
                            LabeledContent("Routes", value: "\(device.routes.count)")
                        }
                        .accessibilityIdentifier("settings-routes")
                        NavigationLink {
                            DeviceKeyScreen()
                        } label: {
                            Label("Copy key again", systemImage: "key")
                        }
                        .accessibilityIdentifier("settings-copy-key")
                        Button("Remove device", role: .destructive) { removing = device }
                            .accessibilityIdentifier("settings-remove-device")
                    } header: {
                        Text("Device")
                    }
                    .themedRows()
                }
            }
            if store.hasHub {
                Section {
                    NavigationLink(value: Place.machines) {
                        LabeledContent("Machines", value: "\(store.snapshot.machines.count)")
                    }
                    .accessibilityIdentifier("settings-machines")
                }
                .themedRows()
            }
            AppearanceSection()
            Section {
                Picker("Lock after", selection: $lock.lockAfter) {
                    ForEach(LockAfter.allCases) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("settings-lock-after")
            } header: {
                Text("Security")
            } footer: {
                Text("Face ID or the passcode unlocks Ktrlr after this long in the background. It always asks on a fresh launch.")
            }
            .themedRows()
            #if DEBUG
            Section {
                TextField("Wi-Fi name", text: $debugSSID, prompt: Text("empty uses the real network"))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .onSubmit { store.debugNetwork = debugSSID.isEmpty ? nil : .wifi(ssid: debugSSID) }
                    .accessibilityIdentifier("settings-debug-ssid")
            } header: {
                Text("Debug network")
            } footer: {
                Text("The simulator has no Wi-Fi. A name here picks the routes as if the phone were on that network.")
            }
            .themedRows()
            #endif
            Section("About") {
                LabeledContent("Core", value: version())
            }
            .themedRows()
        }
        .themedList()
    }

    @ViewBuilder
    private var emptySection: some View {
        Section {
            #if DEBUG
            if store.hasHub {
                LabeledContent("Hub", value: "Debug bridge")
            }
            #endif
            Button {
                devices.isAdding = true
            } label: {
                Label("Add a device", systemImage: "plus.circle")
            }
            .accessibilityIdentifier("settings-add-device")
        } header: {
            Text("Device")
        } footer: {
            Text("The hub is the machine that runs ktrl. This iPhone reaches it over ssh.")
        }
        .themedRows()
    }

    private var removingShown: Binding<Bool> {
        Binding { removing != nil } set: { if !$0 { removing = nil } }
    }
}

/// A saved device: its name and address, the state of its link, and the key exchange it negotiated.
struct DeviceRow: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let device: Device

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                StatusMark(entry: StatusTable.linkEntry(linkWord), size: 18)
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.name).font(.body.weight(.medium))
                    Text(device.address(route: store.routeInUse))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Text(stateText)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.color(StatusTable.linkEntry(linkWord).token))
                    .accessibilityIdentifier("device-link-state")
            }
            if let label = store.routeLabel {
                Label("via \(label)", systemImage: "arrow.triangle.branch")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("device-route-in-use")
            }
            if let postQuantum = postQuantum {
                KexChip(postQuantum: postQuantum)
            }
            if let issue = store.connectIssue {
                Text(issue.userMessage)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("device-issue")
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("device-\(device.name)")
    }

    private var linkWord: String {
        switch store.link {
        case .connected: "connected"
        case .connecting, .reconnecting: "connecting"
        case .offline: "offline"
        }
    }

    private var stateText: String {
        if store.changedHostKey != nil { return "Host key changed" }
        switch store.link {
        case .connected: return "Connected"
        case .connecting: return "Connecting"
        case .reconnecting: return "Reconnecting"
        case .offline: return "Offline"
        }
    }

    /// The live link's key exchange, or the last one this device negotiated while the link is down.
    private var postQuantum: Bool? {
        if case .connected(_, let live) = store.link { return live }
        return device.postQuantum
    }
}
