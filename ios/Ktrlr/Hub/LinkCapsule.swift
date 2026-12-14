import KtrlrCore
import SwiftUI

/// The hub link at the trailing edge of the navigation bar. A live link is a dot alone; a link that is not up says so in a word.
/// It is always there and never wider than the room beside a centred title, so the title does not move when the link changes:
/// the bar pushes the title aside for anything longer than about ten letters on a narrow phone.
struct LinkCapsule: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme

    var body: some View {
        // With no hub there is no link to describe.
        if store.hasHub {
            let words = Self.words(link: store.link, asOf: store.asOf)
            HStack(spacing: 5) {
                StatusMark(entry: entry, size: 10)
                if let words {
                    Text(words)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .padding(.horizontal, words == nil ? 4 : 10)
            .padding(.vertical, 5)
            .background(theme.color(entry.token).opacity(0.14), in: Capsule())
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Self.sentence(link: store.link, route: store.routeLabel, asOf: store.asOf))
            .accessibilityIdentifier("link-capsule")
        }
    }

    private var entry: StatusEntry {
        switch store.link {
        case .connected: StatusTable.linkEntry("connected")
        case .connecting, .reconnecting: StatusTable.linkEntry("connecting")
        case .offline: StatusTable.linkEntry("offline")
        }
    }

    /// The words beside the mark. None while connected: that is the usual state, and the dot says it. Offline with data on screen,
    /// the mark says offline and the words say when that data was read.
    static func words(link: LinkState, asOf: Date?) -> String? {
        switch link {
        case .connected: nil
        case .connecting, .reconnecting: "Connecting"
        case .offline: asOf.map { $0.formatted(date: .omitted, time: .shortened) } ?? "Offline"
        }
    }

    /// The whole state, for VoiceOver and the tests: the route of a live link, and the time the data is from when there is none.
    static func sentence(link: LinkState, route: String?, asOf: Date?) -> String {
        switch link {
        case .connected: route.map { "Connected via \($0)" } ?? "Connected"
        case .connecting: "Connecting"
        case .reconnecting: "Reconnecting"
        case .offline: asOf.map { "Offline, as of \($0.formatted(date: .omitted, time: .shortened))" } ?? "Offline"
        }
    }
}

extension View {
    /// The link capsule at the trailing edge of the navigation bar.
    func linkCapsule() -> some View {
        toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                LinkCapsule()
            }
            .sharedBackgroundVisibility(.hidden)
        }
    }
}
