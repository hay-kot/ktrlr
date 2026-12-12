import KtrlrCore
import SwiftUI

/// The hub link in one small capsule: connected, connecting, or offline as of a time. It is always there, so it moves nothing.
struct LinkCapsule: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme

    var body: some View {
        // With no hub there is no link to describe.
        if store.hasHub {
            HStack(spacing: 5) {
                StatusMark(entry: entry, size: 10)
                Text(text)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("link-capsule")
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(theme.color(entry.token).opacity(0.14), in: Capsule())
        }
    }

    private var entry: StatusEntry {
        switch store.link {
        case .connected: StatusTable.linkEntry("connected")
        case .connecting, .reconnecting: StatusTable.linkEntry("connecting")
        case .offline: StatusTable.linkEntry("offline")
        }
    }

    private var text: String {
        switch store.link {
        case .connected: store.routeLabel.map { "Connected via \($0)" } ?? "Connected"
        case .connecting: store.hasData ? "Connecting" : "Connecting..."
        case .reconnecting: "Reconnecting"
        case .offline: store.asOf.map { "Offline, as of \($0.formatted(date: .omitted, time: .shortened))" } ?? "Offline"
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
