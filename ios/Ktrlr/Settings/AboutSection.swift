import KtrlrCore
import SwiftUI

struct AboutSection: View {
    @Environment(\.theme) private var theme

    static let privacy = URL(string: "https://ktrlr.app/privacy/")!
    static let support = URL(string: "https://ktrlr.app/support/")!
    static let source = URL(string: "https://github.com/hay-kot/ktrlr")!

    /// The version and the build number, as TestFlight writes them.
    static var appVersion: String {
        let info = Bundle.main.infoDictionary ?? [:]
        return "\(info["CFBundleShortVersionString"] as? String ?? "") (\(info["CFBundleVersion"] as? String ?? ""))"
    }

    var body: some View {
        Section("About") {
            LabeledContent("Version", value: Self.appVersion)
                .accessibilityIdentifier("settings-version")
            LabeledContent("Core", value: version())
            link("Privacy policy", to: Self.privacy, identifier: "settings-privacy")
            link("Support", to: Self.support, identifier: "settings-support")
            link("Source code", to: Self.source, identifier: "settings-source")
            NavigationLink(value: Place.licences) {
                Text("Licences")
            }
            .accessibilityIdentifier("settings-licences")
        }
        .themedRows()
    }

    private func link(_ title: String, to url: URL, identifier: String) -> some View {
        Link(destination: url) {
            HStack {
                Text(title).foregroundStyle(theme.color("foreground"))
                Spacer()
                Image(systemName: "arrow.up.right")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(theme.color("dim"))
                    .accessibilityHidden(true)
            }
        }
        .accessibilityIdentifier(identifier)
    }
}
