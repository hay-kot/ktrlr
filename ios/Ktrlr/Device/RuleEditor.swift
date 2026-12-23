import SwiftUI

/// A form row with its label in view: the label leads and the field trails, as in the system's own forms. A placeholder alone
/// disappears once the person types, so it only shows an example.
struct LabeledField: View {
    enum Kind { case text, host, number, literal }

    let title: String
    @Binding var text: String
    var prompt: String?
    var kind = Kind.text
    let identifier: String

    var body: some View {
        LabeledContent(title) {
            TextField(title, text: $text, prompt: prompt.map { Text($0) })
                .multilineTextAlignment(.trailing)
                .textInputAutocapitalization(kind == .host || kind == .literal ? .never : nil)
                .autocorrectionDisabled(kind == .host || kind == .literal)
                .keyboardType(keyboardType)
                .accessibilityIdentifier(identifier)
        }
    }

    private var keyboardType: UIKeyboardType {
        switch kind {
        case .text, .literal: .default
        case .host: .URL
        case .number: .numberPad
        }
    }
}

/// When a route is used, one row with a tick for each choice, and the Wi-Fi names it needs.
struct RuleEditor: View {
    @Environment(\.theme) private var theme
    @Binding var rule: RuleDraft
    let idPrefix: String
    /// Set once, so the row of a saved Wi-Fi rule stays while the person tries the others.
    @State private var offered: [RuleDraft.Kind]

    init(rule: Binding<RuleDraft>, idPrefix: String) {
        _rule = rule
        self.idPrefix = idPrefix
        _offered = State(initialValue: RuleDraft.Kind.offered(for: rule.wrappedValue.kind))
    }

    var body: some View {
        ForEach(offered) { kind in
            Button {
                rule.kind = kind
            } label: {
                HStack {
                    Text(kind.rawValue)
                    Spacer()
                    Image(systemName: "checkmark")
                        .fontWeight(.semibold)
                        .opacity(rule.kind == kind ? 1 : 0)
                        .accessibilityHidden(true)
                }
                .contentShape(Rectangle())
            }
            .foregroundStyle(theme.color("foreground"))
            .accessibilityAddTraits(rule.kind == kind ? .isSelected : [])
            .accessibilityIdentifier("\(idPrefix)-rule-\(kind.id)")
        }
        if rule.kind == .wifi {
            LabeledField(title: "Wi-Fi names", text: $rule.namesText, prompt: "Home, Home 5G", kind: .literal, identifier: "\(idPrefix)-ssids")
        }
    }
}

/// The field ids of one address, which the UI tests look up.
struct AddressIDs {
    let name: String
    let host: String
    let port: String
    let rulePrefix: String
}

/// One address as a form section: Name, Host, Port, then Use and Wi-Fi names. The section's footer says in plain words when the
/// app uses the address. Without a rule (the only address of a device) there is no Name and no Use: it serves every network.
struct AddressSection: View {
    let title: String
    var name: Binding<String>?
    @Binding var host: String
    @Binding var portText: String
    var rule: Binding<RuleDraft>?
    var namePrompt = ""
    let ids: AddressIDs
    var singleFooter = ""
    var permissionNote = false

    var body: some View {
        Section {
            if let name {
                LabeledField(title: "Name", text: name, prompt: namePrompt, identifier: ids.name)
            }
            LabeledField(title: "Host", text: $host, prompt: "studio.example.net", kind: .host, identifier: ids.host)
            LabeledField(title: "Port", text: $portText, kind: .number, identifier: ids.port)
            if let rule {
                RuleEditor(rule: rule, idPrefix: ids.rulePrefix)
            }
        } header: {
            Text(title)
        } footer: {
            VStack(alignment: .leading, spacing: 6) {
                Text(rule?.wrappedValue.explanation ?? singleFooter)
                if permissionNote, rule?.wrappedValue.kind == .wifi {
                    Text(RuleDraft.wifiNameNote)
                }
            }
        }
        .themedRows()
    }
}
