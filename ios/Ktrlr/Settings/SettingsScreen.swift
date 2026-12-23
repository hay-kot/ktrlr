import KtrlrCore
import SwiftUI

struct SettingsScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(AppLock.self) private var lock
    @Environment(PushCenter.self) private var push: PushCenter?
    @Environment(\.theme) private var theme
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
        .sheet(item: $removing) { device in
            ActionSheet(title: "Remove \(device.name)?", name: "", cancelIdentifier: "settings-remove-cancel",
                        primary: SheetPrimary(title: "Remove", isDanger: true, identifier: "settings-remove-confirm") {
                            removing = nil
                            devices.remove(device, from: store)
                        }, dismiss: { removing = nil }) {
                Text("This iPhone forgets the hub and its host key. The key stays in the hub's authorized_keys until you delete it there.")
                    .foregroundStyle(theme.color("muted"))
            }
        }
    }

    private var list: some View {
        List {
            if devices.devices.isEmpty {
                emptySection
            } else {
                ForEach(devices.devices) { device in
                    Section {
                        DeviceRow(device: device)
                        if store.hasHub { machinesLink }
                        NavigationLink {
                            RoutesScreen(deviceID: device.id)
                        } label: {
                            LabeledContent("Routes", value: "\(device.routes.count)")
                        }
                        .accessibilityIdentifier("settings-routes")
                        NavigationLink {
                            DeviceKeyScreen()
                        } label: {
                            Text("This iPhone's key")
                        }
                        .accessibilityIdentifier("settings-copy-key")
                        Button { removing = device } label: {
                            Text("Remove device")
                                .foregroundStyle(theme.color("danger"))
                        }
                        .accessibilityIdentifier("settings-remove-device")
                    } header: {
                        Text("Hub")
                    }
                    .themedRows()
                }
            }
            if let push, let device = devices.pushDevice {
                NotificationsSection(push: push, hubName: device.name)
            }
            AppearanceSection()
            Section {
                NavigationLink(value: Place.lockAfter) {
                    LabeledContent("Lock after", value: lock.lockAfter.title)
                }
                .accessibilityIdentifier("settings-lock-after")
            } header: {
                Text("Security")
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
            AboutSection()
        }
        .themedList()
    }

    @ViewBuilder
    private var emptySection: some View {
        Section {
            if devices.isDemo {
                LabeledContent("Hub", value: "Demo")
                machinesLink
                Button {
                    devices.leaveDemo(on: store)
                } label: {
                    Label("Leave demo", systemImage: "xmark.circle")
                }
                .accessibilityIdentifier("settings-leave-demo")
            } else {
                #if DEBUG
                if store.hasHub {
                    LabeledContent("Hub", value: "Debug bridge")
                    machinesLink
                }
                #endif
            }
            Button {
                devices.isAdding = true
            } label: {
                Label("Add a device", systemImage: "plus.circle")
            }
            .accessibilityIdentifier("settings-add-device")
            if devices.canStartDemo(on: store) {
                Button {
                    devices.startDemo(on: store)
                } label: {
                    Label("Try the demo", systemImage: "play.circle")
                }
                .accessibilityIdentifier("settings-try-demo")
            }
        } header: {
            Text("Hub")
        } footer: {
            Text("The hub is the machine that runs ktrl. This iPhone reaches it over ssh.")
        }
        .themedRows()
    }

    private var machinesLink: some View {
        NavigationLink(value: Place.machines) {
            LabeledContent("Machines", value: machinesValue)
        }
        .accessibilityIdentifier("settings-machines")
    }

    /// The hub's count, and how many of them the hub cannot reach.
    private var machinesValue: String {
        let machines = store.snapshot.machines
        let offline = machines.filter { StatusTable.linkEntry($0.link).word == "offline" }.count
        switch offline {
        case 0: return "\(machines.count)"
        case 1: return "\(machines.count), one offline"
        default: return "\(machines.count), \(offline) offline"
        }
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
                    addressLine
                }
                Spacer()
                Text(stateText)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.color(StatusTable.linkEntry(linkWord).token))
                    .accessibilityIdentifier("device-link-state")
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

    @ViewBuilder
    private var addressLine: some View {
        let address = device.address(route: store.routeInUse)
        if let label = store.routeLabel {
            Text("\(address), via \(label)")
                .font(.caption)
                .foregroundStyle(.secondary)
                .accessibilityIdentifier("device-route-in-use")
        } else {
            Text(address)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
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
