import KtrlrCore
import XCTest

@testable import Ktrlr

final class FakeProbe: DeviceProbe, @unchecked Sendable {
    @Guarded var outcomes: [ConnectOutcome]
    @Guarded private(set) var pinned: [String] = []
    @Guarded private(set) var connects = 0
    @Guarded private(set) var disconnects = 0
    /// Runs while a connect is on its way, as a pairing link or a tap would arrive.
    @Guarded var whileConnecting: (@MainActor () -> Void)? = nil

    init(_ outcomes: [ConnectOutcome]) { self.outcomes = outcomes }

    func connect() async -> ConnectOutcome {
        connects += 1
        if let whileConnecting { await MainActor.run { whileConnecting() } }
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
        XCTAssertNil(model.routes, "the second address needs a host")
        model.primaryRouteName = "Home Wi-Fi"
        model.second?.name = "Tailscale"
        model.second?.host = "studio.tail1234.ts.net"
        XCTAssertEqual(model.routes?.map(\.rule), [.anyOtherNetwork, .anyOtherNetwork], "both are tried, in order")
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

    // MARK: Pairing codes

    private let codeKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"

    private func code(extra: String? = nil) -> String {
        let routes = extra.map { [PairingRoute(label: "Tailscale", host: $0, port: nil)] } ?? []
        return encodePairing(pairing: Pairing(name: "Studio", user: "demo", host: "studio.local", port: 2200, hostKey: codeKey, routes: routes))
    }

    private func pairedModel(_ probe: FakeProbe, configs: @escaping (DeviceConfig) -> Void = { _ in }) -> AddDeviceModel {
        AddDeviceModel(keys: keys, makeProbe: { configs($0); return probe }, commit: { self.committed.append($0) })
    }

    func testAPairingCodeFillsTheFormAndConnectsWithItsKeyPinnedAndNoTrustSheet() async {
        let hostKey = HostKey(algorithm: "ssh-ed25519", openssh: codeKey, sha256: "SHA256:demo")
        let probe = FakeProbe([.keyRefused(publicKeyLine: "x"), .connected(kex: "k", postQuantum: true, hostKey: hostKey)])
        var configs: [DeviceConfig] = []
        let model = pairedModel(probe) { configs.append($0) }
        model.apply(code: code(), from: .scanned)
        XCTAssertNil(model.codeError)
        XCTAssertEqual([model.name, model.user, model.host, model.portText], ["Studio", "demo", "studio.local", "2200"])
        XCTAssertNil(model.second, "a code with one address shows the one-address form")
        XCTAssertEqual(model.codeFingerprint, HostKeyFingerprint.sha256(openssh: codeKey))
        await model.connect()
        XCTAssertEqual(configs.first?.pinnedHostKey, codeKey, "the first connect already checks the code's key")
        XCTAssertEqual(model.phase, .failed(.keyRefused), "the key exchange is still by hand")
        await model.connect()
        XCTAssertEqual(model.phase, .added)
        XCTAssertEqual(committed.first?.pinnedHostKey, codeKey)
        XCTAssertTrue(probe.pinned.isEmpty, "nothing was trusted on first use")
    }

    func testALinkThatOpenedTheAppDialsAndSavesNothingUntilThePersonConfirms() async {
        let hostKey = HostKey(algorithm: "ssh-ed25519", openssh: codeKey, sha256: "SHA256:demo")
        let probe = FakeProbe([.connected(kex: "k", postQuantum: true, hostKey: hostKey)])
        var dialled = 0
        let model = pairedModel(probe) { _ in dialled += 1 }
        model.apply(code: code(), from: .link)
        // Whatever the link started would run before this task goes on.
        for _ in 0..<100 { await Task.yield() }
        guard case .code = model.screen else { return XCTFail("the sheet asks first, got \(model.screen)") }
        XCTAssertEqual([dialled, probe.connects, probe.pinned.count, committed.count], [0, 0, 0, 0])
        // Trust and connect, the sheet's button.
        await model.connect()
        XCTAssertEqual([dialled, probe.connects, committed.count], [1, 1, 1])
    }

    func testACodeWithAnExtraAddressFillsBothAndBothAreDialledOnAnyNetwork() {
        let model = pairedModel(FakeProbe([]))
        model.apply(code: code(extra: "studio.tail1234.ts.net"), from: .scanned)
        XCTAssertEqual(model.routes?.map(\.title), ["Home network", "Tailscale"])
        XCTAssertEqual(model.routes?.map(\.host), ["studio.local", "studio.tail1234.ts.net"])
        XCTAssertEqual(model.routes?.map(\.port), [2200, 2200])
        XCTAssertEqual(model.routes?.map(\.rule), [.anyOtherNetwork, .anyOtherNetwork])
        XCTAssertNotNil(model.codeFingerprint)
    }

    func testAHostTypedOverTheCodesLosesTheCodesPin() async {
        var configs: [DeviceConfig] = []
        let model = pairedModel(FakeProbe([.hostKeyUnknown(hostKey: demoHostKey, kex: "k", postQuantum: false)])) { configs.append($0) }
        model.apply(code: code(), from: .scanned)
        model.host = "other.example.net"
        XCTAssertNil(model.codeFingerprint)
        await model.connect()
        XCTAssertNil(configs.first?.pinnedHostKey)
        guard case .trust = model.phase else { return XCTFail("a typed host is trusted on first use, got \(model.phase)") }
    }

    func testACodeThatDoesNotReadSaysWhyAndLeavesTheForm() {
        let model = model(FakeProbe([]))
        model.apply(code: "https://example.com", from: .scanned)
        XCTAssertEqual(model.codeError, "this is not a ktrlr pairing code")
        XCTAssertEqual(model.host, "studio.example.net")
        XCTAssertNil(model.codeFingerprint)
        model.apply(code: code(), from: .scanned)
        XCTAssertNil(model.codeError, "a good code clears the error")
    }

    func testAChangedKeyAgainstTheCodeBlocks() async {
        let model = pairedModel(FakeProbe([.hostKeyChanged(pinned: codeKey, offered: demoHostKey)]))
        model.apply(code: code(), from: .scanned)
        await model.connect()
        XCTAssertEqual(model.phase, .changed(pinned: codeKey, offered: demoHostKey))
        XCTAssertTrue(committed.isEmpty)
    }

    // MARK: Screens

    func testTheSheetStartsOnTheWaysAndFollowsTheStepThePersonPicks() {
        let model = AddDeviceModel(keys: keys, makeProbe: { _ in FakeProbe([]) }, commit: { _ in })
        XCTAssertEqual(model.screen, .ways)
        model.show(.scan)
        XCTAssertEqual(model.screen, .scan)
        model.show(.form)
        XCTAssertEqual(model.screen, .form)
        model.show(.ways)
        XCTAssertEqual(model.screen, .ways)
    }

    func testACodeShowsItsKeyToTrustAndARefusedKeyShowsTheCommand() async {
        let hostKey = HostKey(algorithm: "ssh-ed25519", openssh: codeKey, sha256: "SHA256:demo")
        let model = pairedModel(FakeProbe([.keyRefused(publicKeyLine: "x"), .connected(kex: "k", postQuantum: true, hostKey: hostKey)]))
        model.show(.scan)
        model.apply(code: code(), from: .scanned)
        let offer = AddDeviceModel.CodeOffer(source: .scanned, name: "Studio", host: "studio.local", fingerprint: HostKeyFingerprint.sha256(openssh: codeKey) ?? "", algorithm: "ssh-ed25519")
        XCTAssertEqual(model.screen, .code(offer), "the code's own key, before anything is dialled")
        await model.connect()
        XCTAssertEqual(model.screen, .key, "the hub answered and does not know this iPhone")
        await model.connect()
        XCTAssertEqual(model.phase, .added)
        XCTAssertEqual(model.screen, .key, "the content stays under the sheet while it closes")
    }

    func testOnlyTheAppsOwnCameraMayCallTheKeyScanned() {
        let model = pairedModel(FakeProbe([]))
        func offer(_ source: AddDeviceModel.CodeSource) -> AddDeviceModel.CodeOffer? {
            model.apply(code: code(), from: source)
            guard case .code(let offer) = model.screen else { return nil }
            return offer
        }
        XCTAssertEqual(offer(.scanned)?.source.keyNote, "Same key as in the code you scanned.")
        XCTAssertEqual(offer(.scanned)?.source.needsCheck, false)
        for source in [AddDeviceModel.CodeSource.pasted, .link] {
            let shown = offer(source)?.source
            XCTAssertEqual(shown, source, "the last code's source, not the first one's")
            XCTAssertEqual(shown?.keyNote.contains("you scanned"), false, "nobody saw this person scan it")
            XCTAssertEqual(shown?.needsCheck, true, "the sheet says how to check the fingerprint on the hub")
        }
    }

    func testATypedHubAsksForTrustAndCancelGoesBackToTheForm() async {
        let model = model(FakeProbe([.hostKeyUnknown(hostKey: demoHostKey, kex: "k", postQuantum: false)]))
        model.show(.form)
        await model.connect()
        XCTAssertEqual(model.screen, .trust(.init(hostKey: demoHostKey, kex: "k", postQuantum: false)))
        model.backToForm()
        XCTAssertEqual(model.screen, .form)
    }

    func testAFailedConnectShowsTheFormWithItsMessageAndGoingBackClearsIt() async {
        let model = pairedModel(FakeProbe([.unreachable(step: .tcp, message: "connection refused")]))
        model.apply(code: code(), from: .scanned)
        await model.connect()
        XCTAssertEqual(model.screen, .form, "the address may be what is wrong, so the form shows")
        model.show(.ways)
        XCTAssertEqual(model.phase, .editing)
        XCTAssertEqual(model.screen, .ways)
    }

    func testTurningTheCodesKeyDownForgetsTheCodeSoAHandFormCarriesNoPin() {
        let model = pairedModel(FakeProbe([]))
        model.apply(code: code(), from: .scanned)
        XCTAssertNotNil(model.codeFingerprint)
        model.show(.ways)
        model.show(.form)
        XCTAssertNil(model.codeFingerprint, "the code's key is gone with the code")
        XCTAssertEqual([model.name, model.user, model.host, model.portText], ["", "", "", "22"], "and so is what it filled in")
        XCTAssertNil(model.second)
    }

    func testBackFromThisIPhonesKeyOpensTheFormAndKeepsWhatWasTyped() async {
        let model = model(FakeProbe([.hostKeyUnknown(hostKey: demoHostKey, kex: "k", postQuantum: false), .keyRefused(publicKeyLine: "x")]))
        model.show(.form)
        await model.connect()
        await model.trust(.init(hostKey: demoHostKey, kex: "k", postQuantum: false))
        XCTAssertEqual(model.screen, .key)
        model.back()
        XCTAssertEqual(model.screen, .form)
        XCTAssertEqual(model.phase, .editing)
        XCTAssertEqual([model.host, model.user], ["studio.example.net", "demo"])
    }

    func testACodeThatArrivesWhileAConnectRunsIsNotTaken() async {
        let probe = FakeProbe([.connected(kex: "k", postQuantum: false, hostKey: demoHostKey)])
        let model = model(probe)
        model.show(.form)
        probe.whileConnecting = { model.apply(code: self.code(), from: .scanned) }
        await model.connect()
        XCTAssertEqual(model.phase, .added)
        XCTAssertEqual(model.host, "studio.example.net", "the form is still the one that connected")
        XCTAssertEqual(committed.map(\.routes.first?.host), ["studio.example.net"])
    }

    func testACodeThatDoesNotReadGoesBackToTheWaysWithItsReason() {
        let model = AddDeviceModel(keys: keys, makeProbe: { _ in FakeProbe([]) }, commit: { _ in })
        model.show(.scan)
        model.apply(code: "ktrlr://pair#nothing", from: .scanned)
        XCTAssertNotNil(model.codeError)
        XCTAssertEqual(model.screen, .ways)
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

    /// Walks what a view's body holds, so a test can press a button the way the screen wired it.
    private func firstView<V>(_ type: V.Type, in value: Any, depth: Int = 0) -> V? {
        if let found = value as? V { return found }
        guard depth < 40 else { return nil }
        for child in Mirror(reflecting: value).children {
            if let found = firstView(type, in: child.value, depth: depth + 1) { return found }
        }
        return nil
    }

    func testALinkPastedOnEitherScreenIsNotCalledScanned() throws {
        for step in [AddDeviceModel.Step.ways, .scan] {
            let model = pairedModel(FakeProbe([]))
            model.show(step)
            let sheet = AddDeviceFlow(model: model) { _ in }.body
            let screen: Any = step == .scan ? try XCTUnwrap(firstView(ScanStep.self, in: sheet)).body : try XCTUnwrap(firstView(WaysStep.self, in: sheet)).body
            try XCTUnwrap(firstView(PasteLinkRow.self, in: screen)).apply(code())
            guard case .code(let offer) = model.screen else { return XCTFail("\(step): \(model.screen)") }
            XCTAssertEqual(offer.source, .pasted, "\(step): \(offer.source.keyNote)")
        }
    }
}
