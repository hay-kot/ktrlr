import SwiftUI

/// What a hub-backed screen shows before any device is added: a way to start Add a device.
struct NoDevice: View {
    @Environment(DeviceManager.self) private var devices
    let reason: String

    var body: some View {
        ContentUnavailableView {
            Label("No hub yet", systemImage: "server.rack")
        } description: {
            Text(reason)
        } actions: {
            Button("Add a device") { devices.isAdding = true }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("empty-add-device")
        }
    }
}
