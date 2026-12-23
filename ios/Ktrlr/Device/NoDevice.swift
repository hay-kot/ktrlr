import SwiftUI

/// What a hub-backed page shows before any device is added: what a hub is, the way to add one, and where ktrlr comes from.
struct NoDevice: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    private static let site = URL(string: "https://ktrlr.app")!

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
            Link(destination: Self.site) {
                Text("Get ktrlr for your computer at \(Text("ktrlr.app").foregroundStyle(theme.color("foreground")).underline())")
                    .font(.subheadline)
                    .foregroundStyle(theme.color("muted"))
                    .multilineTextAlignment(.leading)
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("empty-get-ktrlr")
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(theme.color("background"))
    }
}
