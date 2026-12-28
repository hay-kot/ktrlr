import KtrlrCore
import SwiftUI

/// Every feed of every machine, as a page pushed over the tree. The feeds of a machine that cannot be reached stay, dimmed, and open on
/// what was read of them.
struct InboxScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Inbox") { PageMark() }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) {
            if store.hasHub { ConnectionStrip() }
        }
        .navigationTitle("Inbox")
        .noNavigationBar()
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice()
        } else if !store.hasData {
            HubNoData()
        } else if store.snapshot.feeds.isEmpty, !store.isLive {
            HubNoData()
        } else if store.snapshot.feeds.isEmpty {
            ContentUnavailableView {
                Label("No feeds yet", systemImage: "tray")
            } description: {
                Text("Make an inbox on the computer. Agents and workflows post their results to it.")
            }
            .accessibilityIdentifier("inbox-empty")
        } else {
            FeedList(feeds: store.snapshot.feeds)
        }
    }
}

struct FeedList: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    let feeds: [Feed]

    var body: some View {
        let groups = FeedGroup.of(feeds)
        let namesMachines = groups.contains { $0.machine != "local" }
        List {
            ForEach(groups) { group in
                if namesMachines, group.startsMachine {
                    MachineHeading(name: devices.label(of: group.machine), isOffline: group.isStale).treeRow()
                }
                if !group.folders.isEmpty {
                    Text(group.folders.joined(separator: " / ")).groupHeading(theme)
                        .accessibilityAddTraits(.isHeader)
                        .treeRow()
                }
                ForEach(group.feeds, id: \.id) { FeedRow(feed: $0).treeRow() }
            }
        }
        .treeList()
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .accessibilityIdentifier("feed-list")
    }
}

/// The feeds of one folder, or of one machine that are in none, in the order the core lists them.
struct FeedGroup: Identifiable, Equatable {
    let machine: String
    let folders: [String]
    let startsMachine: Bool
    var feeds: [Feed]

    /// Two folders of a machine can have one name, and a feed is in one place only.
    var id: String { feeds.first?.id ?? machine }
    var isStale: Bool { feeds.allSatisfy(\.stale) }

    static func of(_ feeds: [Feed]) -> [FeedGroup] {
        var groups: [FeedGroup] = []
        for feed in feeds {
            if let last = groups.last, last.machine == feed.machine, last.folders == feed.folders {
                groups[groups.count - 1].feeds.append(feed)
            } else {
                groups.append(FeedGroup(machine: feed.machine, folders: feed.folders, startsMachine: groups.last?.machine != feed.machine, feeds: [feed]))
            }
        }
        return groups
    }
}

private struct FeedRow: View {
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let feed: Feed

    var body: some View {
        Button { nav.push(.feed(feed.id), over: 1) } label: {
            HStack(spacing: 12) {
                RowIcon(name: "tray")
                Text(feed.name)
                    .font(.body.weight(feed.unread > 0 ? .semibold : .regular))
                    .foregroundStyle(theme.color("foreground"))
                    .lineLimit(2)
                Spacer(minLength: 8)
                if feed.unread > 0 { UnreadPill(label: unreadLabel(unread: feed.unread)) }
                Image(systemName: "chevron.right")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(theme.color("dim"))
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, TreeInset.edge)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
            .opacity(feed.stale ? 0.55 : 1)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .accessibilityLabel(feed.unread > 0 ? "\(feed.name), \(feed.unread) unread" : feed.name)
        .accessibilityIdentifier("feed-\(feed.name)")
    }
}
