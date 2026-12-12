import SwiftUI

/// The picker for when a route is used, and the Wi-Fi names it needs.
struct RuleEditor: View {
    @Binding var rule: RuleDraft
    let idPrefix: String

    var body: some View {
        Picker("Used", selection: $rule.kind) {
            ForEach(RuleDraft.Kind.allCases) { kind in
                Text(kind.rawValue).tag(kind)
            }
        }
        .accessibilityIdentifier("\(idPrefix)-rule")
        if rule.kind == .wifi {
            TextField("Wi-Fi names", text: $rule.namesText, prompt: Text("Home, Home 5G"))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .accessibilityIdentifier("\(idPrefix)-ssids")
        }
    }
}
