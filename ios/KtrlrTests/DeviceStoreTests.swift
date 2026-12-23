import XCTest

@testable import Ktrlr

@MainActor
final class DeviceStoreTests: XCTestCase {
    private var url: URL!

    override func setUp() async throws {
        url = FileManager.default.temporaryDirectory.appendingPathComponent("devices-\(UUID().uuidString)/devices.json")
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
    }

    func testDevicesRoundTripThroughTheFile() {
        let store = DeviceStore(url: url)
        XCTAssertNil(store.active)
        var device = Device(name: "Studio", host: "studio.example.net", user: "demo", pinnedHostKey: "ssh-ed25519 AAAA")
        device.kex = "mlkem768x25519-sha256"
        device.postQuantum = true
        store.add(device)

        let reopened = DeviceStore(url: url)
        XCTAssertEqual(reopened.devices, [device])
        XCTAssertEqual(reopened.active?.address, "demo@studio.example.net")
    }

    func testUpdateChangesOneDeviceAndRemoveForgetsIt() {
        let store = DeviceStore(url: url)
        let device = Device(name: "Studio", host: "studio", port: 2222, user: "demo")
        store.add(device)
        store.update(device.id) { $0.pinnedHostKey = "ssh-ed25519 BBBB" }
        XCTAssertEqual(DeviceStore(url: url).active?.pinnedHostKey, "ssh-ed25519 BBBB")
        XCTAssertEqual(store.active?.address, "demo@studio:2222")
        store.remove(device.id)
        XCTAssertTrue(DeviceStore(url: url).devices.isEmpty)
    }

    func testAFileThatCannotBeReadIsNoDevices() throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("not json".utf8).write(to: url)
        XCTAssertTrue(DeviceStore(url: url).devices.isEmpty)
    }

    func testAFileThatCannotBeReadStillCountsForTheLock() throws {
        XCTAssertFalse(DeviceStore(url: url).mayHoldDevices, "no file, no hub")
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("not json".utf8).write(to: url)
        let store = DeviceStore(url: url)
        XCTAssertTrue(store.mayHoldDevices)
        let device = Device(name: "Studio", host: "studio", user: "demo")
        store.add(device)
        XCTAssertTrue(store.mayHoldDevices)
        store.remove(device.id)
        XCTAssertFalse(store.mayHoldDevices)
    }
}
