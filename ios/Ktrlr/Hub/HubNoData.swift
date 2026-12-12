import SwiftUI

/// What a hub-backed list shows before the first snapshot: the first connect is under way, or it failed.
struct HubNoData: View {
    @Environment(HubStore.self) private var store

    var body: some View {
        switch store.link {
        case .connecting, .reconnecting:
            ProgressView("Connecting...")
        case .offline(let reason):
            ContentUnavailableView {
                Label("Cannot reach the hub", systemImage: "wifi.exclamationmark")
            } description: {
                Text(reason)
            } actions: {
                Button("Try again") { store.wake() }
            }
        case .connected:
            ProgressView("Reading sessions...")
        }
    }
}
