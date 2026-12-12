import KtrlrCore
import SwiftUI

/// Everything that needs the person, by machine, newest first. The rows come from the core's Needs you items; this view holds
/// no rules about where they come from.
struct NeedsYouTab: View {
    @Environment(HubStore.self) private var store

    var body: some View {
        NavigationStack {
            content
                .themedList()
                .navigationTitle("Needs you")
                .navigationBarTitleDisplayMode(.inline)
                .linkCapsule()
                .navigationDestination(for: SessionRef.self) { SessionScreen(id: $0.id).id($0.id) }
                .navigationDestination(for: LooseTerminalRef.self) { terminal in
                    TerminalPage(title: terminal.name, address: terminal.address) { cols, rows, palette, listener in
                        try await store.openTerminal(address: terminal.address, cols: cols, rows: rows, palette: palette, listener: listener)
                    }
                }
        }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice(reason: "Add a device to see what needs you.")
        } else if !store.hasData {
            HubNoData()
        } else if store.needsYou.isEmpty {
            ContentUnavailableView("Nothing needs you", systemImage: "checkmark.circle", description: Text("Questions and approvals from your agents show up here."))
                .accessibilityIdentifier("needs-you-empty")
        } else {
            list
        }
    }

    private var list: some View {
        List {
            ForEach(groupNeedsYou(items: store.needsYou), id: \.machine) { group in
                Section {
                    ForEach(group.items, id: \.id) { item in
                        NeedsYouRow(item: item)
                    }
                } header: {
                    HStack {
                        Text(group.machine)
                        Spacer()
                        Text("\(group.items.count)")
                    }
                    .accessibilityElement(children: .combine)
                }
                .themedRows()
            }
        }
        .listStyle(.insetGrouped)
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
    }
}
