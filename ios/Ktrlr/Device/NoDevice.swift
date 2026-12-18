import SwiftUI

/// What a hub-backed page shows before any device is added: what a hub is, and the way to add one.
struct NoDevice: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("No hub yet")
                .font(.title3.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .accessibilityAddTraits(.isHeader)
            Text("The hub is the computer that runs ktrl. This iPhone reaches it over ssh, and the hub reaches your other machines.")
                .foregroundStyle(theme.color("muted"))
            Button {
                devices.isAdding = true
            } label: {
                Text("Add a device")
                    .fontWeight(.semibold)
                    .foregroundStyle(theme.color("accent_foreground"))
                    .padding(.horizontal, 18)
                    .frame(minHeight: 48)
                    .background(theme.color("accent"), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            }
            .buttonStyle(.plain)
            .padding(.top, 4)
            .accessibilityIdentifier("empty-add-device")
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(theme.color("background"))
    }
}
