import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the address forms of Add a device and Settings > Routes in the dark theme. The checks are on the words each section's
/// footer gives; the pictures are written only when ROUTE_SNAPSHOTS names a folder (pass it as TEST_RUNNER_ROUTE_SNAPSHOTS).
@MainActor
final class AddressFormSnapshotTests: XCTestCase {
    private func draw<V: View>(_ view: V, name: String) {
        let themed = view.environment(\.theme, .hive).environment(\.colorScheme, .dark)
        _ = KtrlrTests.draw(themed, in: CGSize(width: 402, height: 1500), fitted: false, folder: "ROUTE_SNAPSHOTS", name: "routes-\(name)")
    }

    func testTwoAddressesDrawAsLabelledSections() {
        var draft = RouteDraft()
        draft.rule = RuleDraft(kind: .wifi, namesText: "Home, Home 5G")
        draft.name = "Home Wi-Fi"
        draft.host = "studio.lan"
        var other = RouteDraft()
        other.name = "Tailscale"
        other.host = "studio.tail1234.ts.net"
        let form = Form {
            AddressSection(
                title: "Home Wi-Fi", name: .constant(draft.name), host: .constant(draft.host), portText: .constant("22"),
                rule: .constant(draft.rule), namePrompt: "Home Wi-Fi",
                ids: AddressIDs(name: "a", host: "b", port: "c", rulePrefix: "d"))
            AddressSection(
                title: "Tailscale", name: .constant(other.name), host: .constant(other.host), portText: .constant("22"),
                rule: .constant(RuleDraft(kind: .never)), namePrompt: "Tailscale",
                ids: AddressIDs(name: "e", host: "f", port: "g", rulePrefix: "h"))
        }.themedList()
        draw(form, name: "two-addresses")
    }

    func testTheSettingsEditorDrawsItsAddressAndLogin() {
        draw(RouteEditor(draft: RouteDraft(), isNew: true) { _ in }, name: "settings-editor")
        draw(RouteEditor(draft: RouteDraft(DeviceRoute(name: "Home Wi-Fi", host: "studio.lan", rule: .onWifi(["Home"]))), isNew: false) { _ in }, name: "settings-editor-wifi")
    }

    func testEachRuleSaysInWordsWhenTheAddressIsUsed() {
        XCTAssertEqual(
            RuleDraft(kind: .wifi, namesText: "Home, Home 5G").explanation,
            "Used on Wi-Fi named Home or Home 5G. Separate names with commas. Names are case-sensitive.")
        XCTAssertEqual(RuleDraft(kind: .anyOther).explanation, "Tried on its own, in the order of the list.")
        XCTAssertTrue(RuleDraft(kind: .never).explanation.hasPrefix("Never picked automatically"))
    }
}
