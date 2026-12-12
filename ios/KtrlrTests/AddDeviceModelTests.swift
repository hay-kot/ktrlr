import KtrlrCore
import XCTest

@testable import Ktrlr

final class FakeProbe: DeviceProbe, @unchecked Sendable {
    var outcomes: [ConnectOutcome]
    private(set) var pinned: [String] = []
    private(set) var connects = 0
    private(set) var disconnects = 0

    init(_ outcomes: [ConnectOutcome]) { self.outcomes = outcomes }

    func connect() async -> ConnectOutcome {
        connects += 1
        return outcomes.removeFirst()
    }

    func pinHostKey(openssh: String) { pinned.append(openssh) }
    func disconnect() async { disconnects += 1 }
}

let demoHostKey = HostKey(algorithm: "ssh-ed25519", openssh: "ssh-ed25519 AAAA", sha256: "SHA256:demo")

@MainActor
final class AddDeviceModelTests: XCTestCase {
    private var service = ""
    private var keys: KeyStore!
    private var committed: [Device] = []

    override func setUp() async throws {
        service = "app.ktrlr.ios.tests.\(UUID().uuidString)"
        keys = try KeyStore(service: service, comment: "ktrlr-test", useSecureEnclave: false)
        committed = []
    }

    override func tearDown() async throws {
        KeyStore.delete(service: service)
    }

    private func model(_ probe: FakeProbe) -> AddDeviceModel {
        let model = AddDeviceModel(keys: keys, makeProbe: { _ in probe }, commit: { self.committed.append($0) })
        model.host = "studio.example.net"
        model.user = "demo"
        return model
    }

    func testASecondAddressMakesTwoRoutesThatShareTheOnePin() async {
        let probe = FakeProbe([
            .hostKeyUnknown(hostKey: demoHostKey, kex: "k", postQuantum: false),
            .connected(kex: "k", postQuantum: false, hostKey: demoHostKey),
        ])
        let model = model(probe)
        XCTAssertEqual(model.routes?.map(\.rule), [.anyOtherNetwork], "one address is used on every network")
        model.addSecondAddress()
        XCTAssertNil(model.routes, "the first address needs a Wi-Fi name and the second a host")
        model.primaryRouteName = "Home Wi-Fi"
        model.primaryRule.namesText = "Home"
        model.second?.name = "Tailscale"
        model.second?.host = "studio.tail1234.ts.net"
        XCTAssertEqual(model.routes?.map(\.rule), [.onWifi(["Home"]), .anyOtherNetwork])
        await model.connect()
        guard case .trust(let offer) = model.phase else { return XCTFail("expected the trust sheet, got \(model.phase)") }
        await model.trust(offer)
        XCTAssertEqual(model.phase, .added)
        let saved = committed[0]
        XCTAssertEqual(saved.routes.map(\.title), ["Home Wi-Fi", "Tailscale"])
        XCTAssertEqual(saved.pinnedHostKey, "ssh-ed25519 AAAA", "the pin is the device's, not a route's")
    }

    func testRemovingTheSecondAddressGoesBackToOneRoute() {
        let model = model(FakeProbe([]))
        model.addSecondAddress()
        model.removeSecondAddress()
        XCTAssertEqual(model.routes?.count, 1)
        XCTAssertTrue(model.canConnect)
    }

    func testAnUnknownHostKeyAsksTheNameThenPinsItAndSavesTheDevice() async {
        let probe = FakeProbe([
            .hostKeyUnknown(hostKey: demoHostKey, kex: "mlkem768x25519-sha256", postQuantum: true),
            .connected(kex: "mlkem768x25519-sha256", postQuantum: true, hostKey: demoHostKey),
        ])
        let model = model(probe)
        await model.connect()
        guard case .trust(let offer) = model.phase else { return XCTFail("expected the trust sheet, got \(model.phase)") }
        XCTAssertTrue(committed.isEmpty, "nothing is saved before the person trusts the key")
        await model.trust(offer)
        XCTAssertEqual(probe.pinned, ["ssh-ed25519 AAAA"])
        XCTAssertEqual(model.phase, .added)
        XCTAssertEqual(committed.count, 1)
        XCTAssertEqual(committed[0].name, "studio.example.net", "no name typed: the host")
        XCTAssertEqual(committed[0].pinnedHostKey, "ssh-ed25519 AAAA")
        XCTAssertEqual(committed[0].postQuantum, true)
        XCTAssertEqual(probe.disconnects, 1, "the probe link closes; the hub store opens its own")
    }

    func testDecliningTheKeyLeavesNothingPinnedOrSaved() async {
        let probe = FakeProbe([.hostKeyUnknown(hostKey: demoHostKey, kex: "x", postQuantum: false)])
        let model = model(probe)
        await model.connect()
        model.backToForm()
        XCTAssertEqual(model.phase, .editing)
        XCTAssertTrue(probe.pinned.isEmpty)
        XCTAssertTrue(committed.isEmpty)
    }

    func testARefusedKeyExplainsItIsNotOnTheHubYet() async {
        let model = model(FakeProbe([.keyRefused(publicKeyLine: "x")]))
        await model.connect()
        XCTAssertEqual(model.phase, .failed(.keyRefused))
        XCTAssertTrue(committed.isEmpty)
    }

    func testUnreachableAndIncompatibleShowTheirMessages() async {
        let model = model(FakeProbe([.unreachable(step: .tcp, message: "connection refused"), .incompatible(message: "ktrl is not installed on the hub")]))
        await model.connect()
        guard case .failed(.message(let first)) = model.phase else { return XCTFail("\(model.phase)") }
        XCTAssertTrue(first.contains("connection refused"), first)
        await model.connect()
        guard case .failed(.message(let second)) = model.phase else { return XCTFail("\(model.phase)") }
        XCTAssertTrue(second.contains("ktrl is not installed"), second)
    }

    func testAChangedKeyBlocksAndOffersNoWayToTrustIt() async {
        let model = model(FakeProbe([.hostKeyChanged(pinned: "ssh-ed25519 AAAA", offered: demoHostKey)]))
        await model.connect()
        XCTAssertEqual(model.phase, .changed(pinned: "ssh-ed25519 AAAA", offered: demoHostKey))
        XCTAssertTrue(committed.isEmpty)
    }

    func testTheFormNeedsAHostAUserAndAPort() {
        let model = model(FakeProbe([]))
        XCTAssertTrue(model.canConnect)
        model.portText = "0"
        XCTAssertFalse(model.canConnect)
        model.portText = "22"
        model.user = " "
        XCTAssertFalse(model.canConnect)
    }
}
