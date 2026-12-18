import SwiftUI

/// One answer of a short list: a row with a tick on the picked one.
struct ChoiceOption: Identifiable {
    let id: String
    let title: String
    let identifier: String
    let isSelected: Bool
    let pick: () -> Void
}

/// A short list of answers as a page of rows with a tick, never a wheel or a menu. A tap applies at once.
struct ChoicePage: View {
    @Environment(\.theme) private var theme
    let title: String
    var footer: String?
    let options: [ChoiceOption]

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: title) { PageMark() }
            List {
                Section {
                    ForEach(options) { option in
                        Button(action: option.pick) {
                            HStack {
                                Text(option.title).foregroundStyle(theme.color("foreground"))
                                Spacer()
                                if option.isSelected {
                                    Image(systemName: "checkmark").foregroundStyle(theme.color("accent"))
                                }
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityElement(children: .combine)
                        .accessibilityAddTraits(option.isSelected ? .isSelected : [])
                        .accessibilityIdentifier(option.identifier)
                    }
                } footer: {
                    if let footer { Text(footer) }
                }
                .themedRows()
            }
            .themedList()
        }
        .noNavigationBar()
        .navigationTitle(title)
    }
}
