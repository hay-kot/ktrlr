import KtrlrCore
import SwiftUI

/// What the strip says: the hub first, then a machine behind it. Nil while everything answers.
struct ConnectionNotice: Equatable {
    let text: String
    /// There is an error to read, not only a wait.
    let hasDetail: Bool

    static func current(link: LinkState, asOf: Date?, hub: String, machines: [Machine], label: (String) -> String) -> ConnectionNotice? {
        let read = asOf.map { ", as of \($0.formatted(date: .omitted, time: .shortened))" } ?? ""
        switch link {
        case .connecting: return ConnectionNotice(text: "Connecting to \(hub)\(read)", hasDetail: false)
        case .reconnecting: return ConnectionNotice(text: "Reconnecting to \(hub)\(read)", hasDetail: false)
        case .offline: return ConnectionNotice(text: "Couldn't connect to \(hub)\(read)", hasDetail: true)
        case .connected:
            let away = outOfReach(machines)
            guard let first = away.first else { return nil }
            let more = away.count > 1 ? " and \(away.count - 1) more" : ""
            return ConnectionNotice(text: "Couldn't connect to \(label(first.name))\(more)", hasDetail: true)
        }
    }

    /// The machines the hub cannot reach. One that is still connecting is not out of reach yet.
    static func outOfReach(_ machines: [Machine]) -> [Machine] {
        machines.filter { $0.name != "local" && StatusTable.linkEntry($0.link).word == "offline" }
    }
}

/// One line over the bar about what cannot be reached. Its room is always kept, so no row moves when a link goes or comes. A tap opens the
/// whole error.
struct ConnectionStrip: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @State private var showsDetail = false

    private var notice: ConnectionNotice? {
        ConnectionNotice.current(link: store.link, asOf: store.asOf, hub: devices.label(of: "local"), machines: store.snapshot.machines) { devices.label(of: $0) }
    }

    var body: some View {
        let notice = notice
        Button { showsDetail = true } label: {
            Text(notice?.text ?? " ")
                .font(.footnote)
                .foregroundStyle(theme.color("muted"))
                .lineLimit(1)
                .padding(.horizontal, 16)
                .padding(.vertical, 5)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(TallTarget(above: 16))
        }
        .buttonStyle(.plain)
        .disabled(notice?.hasDetail != true)
        .overlay(alignment: .top) { Hairline() }
        .overlay(alignment: .bottom) { Hairline() }
        .accessibilityHidden(notice == nil)
        .accessibilityHint(notice?.hasDetail == true ? "Shows the error" : "")
        .accessibilityIdentifier("connection-strip")
        .sheet(isPresented: $showsDetail) {
            ConnectionSheet().presentationDetents([.medium, .large])
        }
    }
}

/// The strip is lower than a finger needs, so its target reaches up over the end of the list.
private struct TallTarget: Shape {
    let above: CGFloat

    func path(in rect: CGRect) -> Path {
        Path(CGRect(x: rect.minX, y: rect.minY - above, width: rect.width, height: rect.height + above))
    }
}

/// Why the hub or a machine behind it cannot be reached, in full, with the ways on.
private struct ConnectionSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss

    private var hubError: String? {
        guard case .offline(let reason) = store.link else { return nil }
        return store.connectIssue?.userMessage ?? reason
    }

    var body: some View {
        let away = ConnectionNotice.outOfReach(store.snapshot.machines)
        NavigationStack {
            List {
                if let hubError {
                    Section(devices.label(of: "local")) {
                        Text(hubError)
                            .foregroundStyle(theme.color("foreground"))
                            .textSelection(.enabled)
                            .accessibilityIdentifier("connection-error")
                    }
                    .themedRows()
                }
                if !away.isEmpty {
                    Section(hubError == nil ? "Out of reach" : "Also out of reach") {
                        ForEach(away, id: \.name) { machine in
                            VStack(alignment: .leading, spacing: 4) {
                                Text(devices.label(of: machine.name)).font(.body.weight(.medium)).foregroundStyle(theme.color("foreground"))
                                Text(Self.detail(machine)).font(.footnote).foregroundStyle(theme.color("muted")).textSelection(.enabled)
                            }
                        }
                    }
                    .themedRows()
                }
                Section {
                    if hubError != nil {
                        Button("Try again") {
                            dismiss()
                            store.wake()
                        }
                        .accessibilityIdentifier("connection-retry")
                    }
                    if hubError != nil, let device = devices.store.active {
                        Button("Routes") {
                            dismiss()
                            nav.path.append(SettingsPlace.routes(device.id))
                        }
                        .accessibilityIdentifier("connection-routes")
                    }
                }
                .themedRows()
            }
            .themedList()
            .navigationTitle("Couldn't connect")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close", systemImage: "xmark") { dismiss() }
                        .accessibilityIdentifier("connection-close")
                }
            }
        }
    }

    private static func detail(_ machine: Machine) -> String {
        let seen = machine.lastSeenMs.map { "Last seen \(Date(timeIntervalSince1970: Double($0) / 1000).formatted(date: .abbreviated, time: .shortened))." }
        let error = machine.error.flatMap { $0.isEmpty ? nil : $0 } ?? StatusTable.linkEntry(machine.link).label
        return [seen, error].compactMap { $0 }.joined(separator: " ")
    }
}
