import KtrlrCore
import SwiftUI

/// The machines the hub links, with each link's state. The hub itself is `local`.
struct MachinesTab: View {
    @Environment(HubStore.self) private var store

    var body: some View {
        NavigationStack {
            content
                .navigationTitle("Machines")
                .navigationBarTitleDisplayMode(.large)
                .linkCapsule()
        }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            ContentUnavailableView("No hub yet", systemImage: "server.rack", description: Text("Add a device to see its machines."))
        } else if store.snapshot.machines.isEmpty {
            if store.hasData {
                ContentUnavailableView("No machines", systemImage: "server.rack")
            } else {
                ProgressView(store.isLive ? "Reading machines..." : "Connecting...")
            }
        } else {
            List {
                Section {
                    ForEach(store.snapshot.machines, id: \.name) { machine in
                        MachineRow(machine: machine, sessions: store.snapshot.sessions.filter { $0.machine == machine.name }.count)
                            .opacity(store.isLive ? 1 : 0.55)
                    }
                } footer: {
                    Text("Add and remove machines on the desktop. The phone talks to the hub only; the hub reaches the rest.")
                }
            }
            .listStyle(.insetGrouped)
            .refreshable { await store.refresh() }
        }
    }
}

struct MachineRow: View {
    @Environment(\.theme) private var theme
    let machine: Machine
    let sessions: Int

    var body: some View {
        let link = StatusTable.linkEntry(machine.link)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 12) {
                StatusMark(entry: link, size: 18)
                VStack(alignment: .leading, spacing: 2) {
                    Text(machine.name == "local" ? "Hub" : machine.name)
                        .font(.body.weight(.medium))
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Text(link.label ?? "")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(theme.color(link.token))
            }
            if link.word == "offline", machine.name != "local" {
                Text("Couldn't connect to \(machine.name)")
                    .font(.footnote.weight(.medium))
                if let error = machine.error, !error.isEmpty {
                    Text(error)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(3)
                }
            }
        }
        .padding(.vertical, 2)
        .opacity(link.word == "offline" ? 0.7 : 1)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("machine-\(machine.name)")
    }

    private var detail: String {
        var parts: [String] = []
        if let version = machine.version {
            parts.append("ktrl \(version)")
        }
        parts.append(sessions == 1 ? "1 session" : "\(sessions) sessions")
        if machine.link != "connected", let seen = machine.lastSeenMs {
            parts.append("last seen \(Date(timeIntervalSince1970: Double(seen) / 1000).formatted(date: .omitted, time: .shortened))")
        }
        return parts.joined(separator: " \u{00b7} ")
    }
}
