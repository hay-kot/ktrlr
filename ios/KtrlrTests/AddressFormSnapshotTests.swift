import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the address forms of Add a device and Settings > Routes in the dark theme. The checks are on the words each section's
/// footer gives; the pictures are written only when ROUTE_SNAPSHOTS names a folder (pass it as TEST_RUNNER_ROUTE_SNAPSHOTS).
@MainActor
final class AddressFormSnapshotTests: XCTestCase {
    private func draw<V: View>(_ view: V, name: String) {
        let host = UIHostingController(rootView: view.environment(\.theme, .hive).environment(\.colorScheme, .dark))
        host.overrideUserInterfaceStyle = .dark
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        let window = scene.map { UIWindow(windowScene: $0) } ?? UIWindow()
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 1500)
        window.rootViewController = host
        window.makeKeyAndVisible()
        host.view.layoutIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let folder = ProcessInfo.processInfo.environment["ROUTE_SNAPSHOTS"], let png = image.pngData() {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: folder).appendingPathComponent("routes-\(name).png"))
        }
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

    func testAddADeviceWithASecondAddressDrawsOneSectionPerAddress() throws {
        let service = "app.ktrlr.ios.tests.\(UUID().uuidString)"
        defer { KeyStore.delete(service: service) }
        let keys = try KeyStore(service: service, comment: "ktrlr-test", useSecureEnclave: false)
        let model = AddDeviceModel(keys: keys, makeProbe: { _ in fatalError("not connected") }, commit: { _ in })
        model.host = "studio.lan"
        model.addSecondAddress()
        model.primaryRouteName = "Home Wi-Fi"
        model.primaryRule.namesText = "Home, Home 5G"
        model.second?.name = "Tailscale"
        model.second?.host = "studio.tail1234.ts.net"
        draw(AddDeviceFlow(model: model) { _ in }, name: "add-device-two-addresses")
        let single = AddDeviceModel(keys: keys, makeProbe: { _ in fatalError("not connected") }, commit: { _ in })
        draw(AddDeviceFlow(model: single) { _ in }, name: "add-device-one-address")
    }

    func testEachRuleSaysInWordsWhenTheAddressIsUsed() {
        XCTAssertEqual(
            RuleDraft(kind: .wifi, namesText: "Home, Home 5G").explanation,
            "Used on Wi-Fi named Home or Home 5G. Separate names with commas. Names are case-sensitive.")
        XCTAssertEqual(RuleDraft(kind: .anyOther).explanation, "Used on any other network.")
        XCTAssertTrue(RuleDraft(kind: .never).explanation.hasPrefix("Never picked automatically"))
    }
}
