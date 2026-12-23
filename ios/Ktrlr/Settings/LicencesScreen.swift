import SwiftUI

struct LicencesScreen: View {
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: "Licences") { PageMark() }
            List {
                Section {
                    Text("Ktrlr is open source under the Apache License 2.0. It is built with the work below.")
                        .font(.footnote)
                        .foregroundStyle(theme.color("muted"))
                }
                .themedRows()
                Section {
                    ForEach(Licence.bundled) { licence in
                        NavigationLink {
                            LicenceText(licence: licence)
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(licence.name).foregroundStyle(theme.color("foreground"))
                                if !licence.kinds.isEmpty {
                                    Text(licence.kinds.joined(separator: ", "))
                                        .font(.footnote)
                                        .foregroundStyle(theme.color("muted"))
                                }
                            }
                        }
                    }
                }
                .themedRows()
            }
            .themedList()
            .accessibilityIdentifier("licences-list")
        }
        .noNavigationBar()
        .navigationTitle("Licences")
    }
}

struct LicenceText: View {
    @Environment(\.theme) private var theme
    let licence: Licence

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: licence.name) { PageMark() }
            ScrollView {
                Text(licence.text)
                    .font(.footnote)
                    .foregroundStyle(theme.color("foreground"))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
            }
        }
        .background(theme.color("background"))
        .noNavigationBar()
        .navigationTitle(licence.name)
    }
}
