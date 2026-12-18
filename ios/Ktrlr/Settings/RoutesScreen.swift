import SwiftUI

/// A device's routes: add, edit, reorder and remove. The order is the order they are tried in.
struct RoutesScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    let deviceID: Device.ID
    @State private var editing: RouteEdit?
    @State private var editMode = EditMode.inactive

    private struct RouteEdit: Identifiable {
        let id = UUID()
        let routeID: UUID?
        var draft: RouteDraft
    }

    private var device: Device? { devices.devices.first { $0.id == deviceID } }

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Routes") {
                PageMark()
                Button(editMode.isEditing ? "Done" : "Edit") {
                    withAnimation { editMode = editMode.isEditing ? .inactive : .active }
                }
                .foregroundStyle(theme.color("accent"))
                .padding(.horizontal, 12)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
                .accessibilityIdentifier("routes-edit")
            }
            list
        }
        .noNavigationBar()
        .navigationTitle("Routes")
        .sheet(item: $editing) { edit in
            if let device {
                let remove: (() -> Void)? = edit.routeID.map { id in
                    { save(device.routes.filter { $0.id != id }, of: device) }
                }
                RouteEditor(draft: edit.draft, isNew: edit.routeID == nil, remove: remove, canRemove: device.routes.count > 1) { draft in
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

    private var list: some View {
        List {
            if let device {
                Section {
                    ForEach(device.routes) { route in
                        Button {
                            editing = RouteEdit(routeID: route.id, draft: RouteDraft(route))
                        } label: {
                            RouteRow(route: route, defaultUser: device.user, isInUse: route.id == routeInUseID(of: device))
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
                    Text("The app uses the first route that fits the network it is on, and does not dial the others. All routes must show the same host key.")
                }
                .themedRows()
            }
        }
        .themedList()
        .environment(\.editMode, $editMode)
    }

    private func routeInUseID(of device: Device) -> UUID? {
        guard store.isLive, let index = store.routeInUse, device.routes.indices.contains(index) else { return nil }
        return device.routes[index].id
    }

    private func save(_ routes: [DeviceRoute], of device: Device) {
        guard routes != device.routes else { return }
        devices.setRoutes(routes, of: device, on: store)
    }
}

struct RouteRow: View {
    @Environment(\.theme) private var theme
    let route: DeviceRoute
    let defaultUser: String
    let isInUse: Bool

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(route.title).font(.body.weight(.medium))
                Text(route.address(defaultUser: defaultUser)).font(.caption).foregroundStyle(.secondary)
                Text(route.rule.summary).font(.caption).foregroundStyle(.secondary)
                    .accessibilityIdentifier("route-rule-summary")
            }
            Spacer()
            if isInUse {
                Text("In use")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.color("accent"))
                    .accessibilityIdentifier("route-in-use")
            }
        }
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .contentShape(Rectangle())
    }
}

/// One route's fields. Save is off until the host, the port and the rule are usable.
struct RouteEditor: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme
    @State var draft: RouteDraft
    let isNew: Bool
    /// Nil for a route that is not saved yet, so there is nothing to remove.
    let remove: (() -> Void)?
    let canRemove: Bool
    let save: (RouteDraft) -> Void

    init(draft: RouteDraft, isNew: Bool, remove: (() -> Void)? = nil, canRemove: Bool = true, save: @escaping (RouteDraft) -> Void) {
        _draft = State(initialValue: draft)
        self.isNew = isNew
        self.remove = remove
        self.canRemove = canRemove
        self.save = save
    }

    var body: some View {
        VStack(spacing: 0) {
            SheetTitle(title: isNew ? "Add a route" : "Edit route", closeIdentifier: "route-close") { dismiss() }
            form
        }
        .background(theme.color("background"))
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SheetFooter(cancel: "Cancel", cancelIdentifier: "route-cancel",
                        primary: SheetPrimary(title: "Save", isEnabled: draft.route() != nil, identifier: "route-save") {
                            save(draft)
                            dismiss()
                        }, dismiss: { dismiss() })
        }
    }

    private var form: some View {
        Form {
            AddressSection(
                title: draft.name.trimmingCharacters(in: .whitespaces).isEmpty ? "Address" : draft.name, name: $draft.name, host: $draft.host,
                portText: $draft.portText, rule: $draft.rule, namePrompt: "Away",
                ids: AddressIDs(name: "route-name", host: "route-host", port: "route-port", rulePrefix: "route"), permissionNote: true)
            Section {
                LabeledField(title: "User", text: $draft.user, prompt: "the device's login", kind: .literal, identifier: "route-user")
            } header: {
                Text("Login")
            } footer: {
                Text("Only when this address needs another login than the device's.")
            }
            .themedRows()
            if let remove {
                Section {
                    Button {
                        remove()
                        dismiss()
                    } label: {
                        Text("Remove route")
                            .foregroundStyle(theme.color("danger"))
                    }
                    .disabled(!canRemove)
                    .accessibilityIdentifier("route-remove")
                }
                .themedRows()
            }
        }
        .themedList()
    }
}
