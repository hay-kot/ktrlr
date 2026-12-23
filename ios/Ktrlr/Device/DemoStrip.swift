import SwiftUI

/// Over every page while the demo runs: that nothing is real, and the way out.
struct DemoStrip: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(spacing: 12) {
            Text("Demo. Nothing here is real.")
                .font(.footnote)
                .foregroundStyle(theme.color("muted"))
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityShowsLargeContentViewer()
            Button { devices.leaveDemo(on: store) } label: {
                Text("Leave")
                    .font(.footnote.weight(.semibold))
                    .underline()
                    .foregroundStyle(theme.color("foreground"))
                    .frame(minWidth: 56, minHeight: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityShowsLargeContentViewer()
            .accessibilityIdentifier("demo-leave")
        }
        .padding(.leading, 16)
        .padding(.trailing, 4)
        // It takes room from every page, so past this size it stays put, as the headers do.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .background(theme.color("raised"), ignoresSafeAreaEdges: .top)
        .overlay(alignment: .bottom) { Hairline() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("demo-strip")
    }
}
