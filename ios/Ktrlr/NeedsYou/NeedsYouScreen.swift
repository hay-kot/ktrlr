import KtrlrCore
import SwiftUI

/// Every question that waits, as a page pushed over the tree. It stays after the last answer and says that nothing needs the person.
struct NeedsYouScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Needs you") { EmptyView() }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) {
            if store.hasHub { ConnectionStrip() }
        }
        .navigationTitle("Needs you")
        .noNavigationBar()
        .onAppear { nav.needsYouAppeared() }
        .onDisappear { nav.needsYouDisappeared() }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice()
        } else if !store.hasData {
            HubNoData()
        } else if store.needsYou.isEmpty {
            ContentUnavailableView("Nothing needs you", systemImage: "checkmark.circle")
                .accessibilityIdentifier("needs-you-empty")
        } else {
            NeedsYouList()
        }
    }
}

/// Each question under its machine, newest first.
struct NeedsYouList: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Environment(PushCenter.self) private var push: PushCenter?
    /// Decided when the questions first show and held, so that the row never pushes a question away from under a finger.
    @State private var offered: Bool?

    private var showsOffer: Bool {
        guard let push else { return false }
        return (offered ?? push.offersPermission) && push.permission == .notDetermined && !push.offerDismissed
    }

    var body: some View {
        List {
            if let push, showsOffer {
                PushOfferRow(push: push).treeRow()
                    .listSectionSeparator(.hidden)
            }
            let groups = groupNeedsYou(items: store.needsYou)
            let namesMachines = groups.contains { $0.machine != "local" }
            ForEach(groups, id: \.machine) { group in
                Section {
                    if namesMachines { MachineHeading(name: devices.label(of: group.machine)).treeRow() }
                    ForEach(group.items, id: \.id) { item in
                        NeedsYouRow(item: item)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 8)
                            .overlay(alignment: .bottom) { Hairline() }
                            .treeRow()
                    }
                }
                .listSectionSeparator(.hidden)
            }
        }
        .treeList()
        .onAppear { if offered == nil { offered = push?.offersPermission } }
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .accessibilityIdentifier("needs-you-list")
    }
}
