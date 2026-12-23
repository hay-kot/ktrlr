import SwiftUI

/// What a hub-backed page shows before any device is added: what a hub is, the way to add one, the demo, and where ktrlr comes from.
struct NoDevice: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    private static let site = URL(string: "https://ktrlr.app")!

    var body: some View {
        // Centred while it fits, and scrolled at the text sizes where it does not.
        GeometryReader { page in
            ScrollView {
                content.frame(minHeight: page.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .background(theme.color("background"))
    }

    private var content: some View {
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
            if devices.canStartDemo(on: store) {
                Button {
                    devices.startDemo(on: store)
                } label: {
                    Text("Try the demo")
                        .fontWeight(.medium)
                        .foregroundStyle(theme.color("foreground"))
                        .padding(.horizontal, 18)
                        .frame(minHeight: 48)
                        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(theme.color("border")))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("empty-try-demo")
            }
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
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
