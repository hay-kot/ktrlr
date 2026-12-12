import SwiftUI

/// A device's routes: add, edit, reorder and remove. The order is the order they are tried in.
struct RoutesScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    let deviceID: Device.ID
    @State private var editing: RouteEdit?

    private struct RouteEdit: Identifiable {
        let id = UUID()
        let routeID: UUID?
        var draft: RouteDraft
    }

    private var device: Device? { devices.devices.first { $0.id == deviceID } }

    var body: some View {
        List {
            if let device {
                Section {
                    ForEach(device.routes) { route in
                        Button {
                            editing = RouteEdit(routeID: route.id, draft: RouteDraft(route))
                        } label: {
                            RouteRow(route: route, defaultUser: device.user)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("route-\(route.title)")
                        .deleteDisabled(device.routes.count < 2)
                    }
                    .onDelete { offsets in
                        var routes = device.routes
                        routes.remove(atOffsets: offsets)
                        save(routes, of: device)
                    }
                    .onMove { from, to in
                        var routes = device.routes
                        routes.move(fromOffsets: from, toOffset: to)
                        save(routes, of: device)
                    }
                    Button {
                        editing = RouteEdit(routeID: nil, draft: RouteDraft())
                    } label: {
                        Label("Add a route", systemImage: "plus.circle")
                    }
                    .accessibilityIdentifier("routes-add")
                } footer: {
                    Text("The app uses the first route whose rule fits the network it is on, and does not dial the others. All routes must show the same host key.")
                }
                .themedRows()
            }
        }
        .themedList()
        .navigationTitle("Routes")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { EditButton().accessibilityIdentifier("routes-edit") }
        .sheet(item: $editing) { edit in
            if let device {
                RouteEditor(draft: edit.draft, isNew: edit.routeID == nil) { draft in
                    guard let route = draft.route(id: edit.routeID ?? UUID()) else { return }
                    var routes = device.routes
                    if let at = routes.firstIndex(where: { $0.id == route.id }) {
                        routes[at] = route
                    } else {
                        routes.append(route)
                    }
                    save(routes, of: device)
                }
            }
        }
    }

    private func save(_ routes: [DeviceRoute], of device: Device) {
        guard routes != device.routes else { return }
        devices.setRoutes(routes, of: device, on: store)
    }
}

struct RouteRow: View {
    let route: DeviceRoute
    let defaultUser: String

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(route.title).font(.body.weight(.medium))
            Text(route.address(defaultUser: defaultUser)).font(.caption).foregroundStyle(.secondary)
            Text(route.rule.summary).font(.caption).foregroundStyle(.secondary)
                .accessibilityIdentifier("route-rule-summary")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

/// One route's fields. Save is off until the host, the port and the rule are usable.
struct RouteEditor: View {
    @Environment(\.dismiss) private var dismiss
    @State var draft: RouteDraft
    let isNew: Bool
    let save: (RouteDraft) -> Void

    var body: some View {
        NavigationStack {
            Form {
                AddressSection(
                    title: draft.name.trimmingCharacters(in: .whitespaces).isEmpty ? "Address" : draft.name, name: $draft.name, host: $draft.host,
                    portText: $draft.portText, rule: $draft.rule, namePrompt: "Tailscale",
                    ids: AddressIDs(name: "route-name", host: "route-host", port: "route-port", rulePrefix: "route"), permissionNote: true)
                Section {
                    LabeledField(title: "User", text: $draft.user, prompt: "the device's login", kind: .literal, identifier: "route-user")
                } header: {
                    Text("Login")
                } footer: {
                    Text("Only when this address needs another login than the device's.")
                }
                .themedRows()
            }
            .themedList()
            .navigationTitle(isNew ? "Add a route" : "Edit route")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.accessibilityIdentifier("route-cancel")
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        save(draft)
                        dismiss()
                    }
                    .disabled(draft.route() == nil)
                    .accessibilityIdentifier("route-save")
                }
            }
        }
    }
}
