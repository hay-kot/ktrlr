import KtrlrCore
import SwiftUI

/// The filter under the header, shown after a pull of the tree. The menu writes the tokens the field understands, so there is one filter
/// and one way to clear it. While the field has focus or text, Cancel takes the menu's place and clears the filter and hides the row.
struct FilterRow: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Binding var filter: String
    var isTyping: FocusState<Bool>.Binding
    let cancel: () -> Void

    private static let target: CGFloat = 44

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 10, style: .continuous) }
    private var isActive: Bool { isTyping.wrappedValue || !filter.isEmpty }

    var body: some View {
        let choices = filterChoices(snapshot: store.snapshot)
        HStack(spacing: 8) {
            field
            if isActive {
                Button("Cancel", action: cancel)
                    .foregroundStyle(theme.color("foreground"))
                    .frame(minHeight: Self.target)
                    .accessibilityIdentifier("filter-cancel")
            } else if !choices.machines.isEmpty || !choices.tags.isEmpty {
                menu(choices)
            }
        }
        .font(.body)
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(theme.color("section_header"))
        .overlay(alignment: .bottom) { Hairline() }
    }

    private var field: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(theme.color("muted"))
                .accessibilityHidden(true)
            TextField("Filter", text: $filter, prompt: Text("Filter").foregroundStyle(theme.color("muted")))
                .foregroundStyle(theme.color("foreground"))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.done)
                .focused(isTyping)
                .frame(maxWidth: .infinity, minHeight: Self.target)
                .accessibilityIdentifier("filter")
            if !filter.isEmpty {
                Button { filter = "" } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(theme.color("muted"))
                        .frame(width: Self.target, height: Self.target)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear the filter")
                .accessibilityIdentifier("filter-clear")
            }
        }
        .padding(.leading, 12)
        .background(theme.color("raised"), in: shape)
        .contentShape(Rectangle())
        .onTapGesture { isTyping.wrappedValue = true }
    }

    private func menu(_ choices: FilterChoices) -> some View {
        Menu {
            section("Machines", choices.machines) { devices.label(of: $0) }
            section("Tags", choices.tags)
        } label: {
            Image(systemName: "line.3.horizontal.decrease")
                .font(.title3.weight(.medium))
                .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                .foregroundStyle(theme.color("foreground"))
                .frame(width: Self.target, height: Self.target)
                .background(theme.color("raised"), in: shape)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("Choose a filter")
        .accessibilityIdentifier("filter-menu")
    }

    @ViewBuilder
    private func section(_ title: String, _ choices: [FilterChoice], name: @escaping (String) -> String = { $0 }) -> some View {
        if !choices.isEmpty {
            Section(title) {
                ForEach(choices, id: \.token) { choice in
                    Button("\(name(choice.label)) \(choice.count)") { filter = choice.token }
                        .accessibilityIdentifier("filter-\(choice.token)")
                }
            }
        }
    }
}
