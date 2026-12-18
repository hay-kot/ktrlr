import KtrlrCore
import SwiftUI

/// The machines the hub links, with each link's state. The hub itself is `local`.
struct MachinesScreen: View {
    @Environment(HubStore.self) private var store

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Machines") { PageMark() }
            content
                .themedList()
        }
        .noNavigationBar()
        .navigationTitle("Machines")
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice()
        } else if store.snapshot.machines.isEmpty {
            if store.hasData {
                ContentUnavailableView("No machines", systemImage: "server.rack")
            } else {
                ProgressView(store.isLive ? "Reading machines..." : "Connecting...")
            }
        } else {
            let machines = store.snapshot.machines
            let hub = machines.filter { $0.name == "local" }
            let others = machines.filter { $0.name != "local" }
            List {
                let note = "Add and remove machines on the computer. The phone talks to the hub only, and the hub reaches the rest."
                if !hub.isEmpty {
                    section("Reached by this iPhone", hub, footer: others.isEmpty ? note : nil)
                }
                if !others.isEmpty {
                    section("Reached by the hub", others, footer: note)
                }
            }
            .listStyle(.insetGrouped)
            .refreshable { await store.refresh() }
        }
    }

    private func section(_ title: String, _ machines: [Machine], footer: String? = nil) -> some View {
        Section {
            ForEach(machines, id: \.name) { machine in
                MachineRow(machine: machine, sessions: store.snapshot.sessions.filter { $0.machine == machine.name }.count)
                    .opacity(store.isLive ? 1 : 0.55)
            }
        } header: {
            Text(title)
        } footer: {
            if let footer { Text(footer) }
        }
        .themedRows()
    }
}

struct MachineRow: View {
    @Environment(\.theme) private var theme
    @Environment(DeviceManager.self) private var devices
    let machine: Machine
    let sessions: Int

    var body: some View {
        let link = StatusTable.linkEntry(machine.link)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                StatusMark(entry: link, size: 18)
                VStack(alignment: .leading, spacing: 2) {
                    Text(devices.label(of: machine.name))
                        .font(.body.weight(.medium))
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .opacity(link.word == "offline" ? 0.7 : 1)
                Spacer()
                Text(link.label ?? "")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.color(link.token))
            }
            .frame(minHeight: 44)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("machine-\(machine.name)")
            if link.word == "offline", machine.name != "local", let error = machine.error, !error.isEmpty {
                Text("\(machine.name): \(error)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(3)
                    .accessibilityIdentifier("machine-error-\(machine.name)")
            }
        }
        .padding(.vertical, 2)
    }

    private var detail: String {
        var parts: [String] = []
        if machine.name == "local" {
            parts.append("Hub")
        }
        if let version = machine.version {
            parts.append("ktrl \(version)")
        }
        parts.append(sessions == 1 ? "1 session" : "\(sessions) sessions")
        if machine.link != "connected", let seen = machine.lastSeenMs {
            parts.append("seen \(Date(timeIntervalSince1970: Double(seen) / 1000).formatted(date: .omitted, time: .shortened))")
        }
        return parts.joined(separator: ", ")
    }
}
