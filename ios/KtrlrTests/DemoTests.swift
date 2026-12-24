import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class DemoTests: XCTestCase {
    private var service = ""
    private var file = URL(fileURLWithPath: "/")

    override func setUp() async throws {
        service = "app.ktrlr.ios.tests.\(UUID().uuidString)"
        file = FileManager.default.temporaryDirectory.appendingPathComponent("demo-\(UUID().uuidString).json")
    }

    override func tearDown() async throws {
        KeyStore.delete(service: service)
        try? FileManager.default.removeItem(at: file)
    }

    private func manager(makesKeys: Bool = false) -> DeviceManager {
        let service = service
        return DeviceManager(store: DeviceStore(url: file), makeKeys: {
            if !makesKeys { XCTFail("the demo makes no key") }
            return try KeyStore(service: service, comment: "demo iphone", useSecureEnclave: false)
        })
    }

    private func wait(_ message: String, until done: () -> Bool) async throws {
        for _ in 0 ..< 3000 {
            if done() { return }
            try await Task.sleep(for: .milliseconds(10))        }
        XCTFail("timed out: \(message)")
    }

    private func startDemo(_ devices: DeviceManager, _ store: HubStore) async throws {
        devices.startDemo(on: store)
        try await wait("the demo's sessions arrive") { store.isLive && !store.snapshot.sessions.isEmpty }
    }

    func testItStartsLeavesAndStartsAgain() async throws {
        let devices = manager()
        let store = HubStore { _ in nil }
        for _ in 0 ..< 2 {
            try await startDemo(devices, store)
            XCTAssertTrue(devices.isDemo)
            XCTAssertEqual(devices.hubName, "demo-mac")
            XCTAssertEqual(devices.label(of: "local"), "demo-mac")
            XCTAssertFalse(devices.canStartDemo(on: store))

            devices.leaveDemo(on: store)
            XCTAssertFalse(devices.isDemo)
            XCTAssertFalse(store.hasHub)
            XCTAssertTrue(store.snapshot.sessions.isEmpty)
            XCTAssertNil(devices.hubName)
            XCTAssertTrue(devices.canStartDemo(on: store))
        }
    }

    func testAddingADeviceEndsTheDemo() async throws {
        let devices = manager(makesKeys: true)
        let store = HubStore { _ in nil }
        try await startDemo(devices, store)

        try devices.add(Device(name: "Studio", host: "studio.invalid", user: "demo"), to: store)

        XCTAssertFalse(devices.isDemo)
        XCTAssertEqual(devices.hubName, "Studio")
        XCTAssertTrue(store.hasHub)
        XCTAssertTrue(store.snapshot.sessions.isEmpty, "nothing of the demo is left")
        devices.leaveDemo(on: store)
        XCTAssertTrue(store.hasHub, "leaving a demo that does not run keeps the real hub")
    }

    func testNotificationsBelongToTheHubOnScreenAndNotToTheFirstSavedOne() throws {
        let devices = manager(makesKeys: true)
        let store = HubStore { _ in nil }
        let studio = Device(name: "Studio", host: "studio.invalid", user: "demo")
        let attic = Device(name: "Attic", host: "attic.invalid", user: "demo")
        try devices.add(studio, to: store)
        XCTAssertEqual(devices.pushDevice?.id, studio.id)
        try devices.add(attic, to: store)
        XCTAssertEqual(devices.pushDevice?.id, attic.id, "the added hub must not get the first one's id and key")

        let relaunched = manager(makesKeys: true)
        XCTAssertEqual(relaunched.pushDevice?.id, studio.id, "a relaunch connects to the first one")
    }

    func testAPhoneWithAHubHasNoDemo() throws {
        let saved = DeviceStore(url: file)
        saved.add(Device(name: "Studio", host: "studio.invalid", user: "demo"))
        let devices = manager()
        let store = HubStore { _ in nil }

        XCTAssertFalse(devices.canStartDemo(on: store))
        devices.startDemo(on: store)

        XCTAssertFalse(devices.isDemo)
        XCTAssertFalse(store.hasHub)
    }

    func testADevicesFileThatCannotBeReadMayHoldAHub() throws {
        try Data("not json".utf8).write(to: file)
        XCTAssertFalse(manager().canStartDemo(on: HubStore { _ in nil }))
    }

    func testADemoRunLeavesNothingOnThePhone() async throws {
        let suite = "demo-tests-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let memory = TrunkMemory(defaults: defaults)
        memory.setFolded(true, "section:Chats")
        memory.setLastPart("shell", of: "box/s-1")
        memory.setLastMachine("studio", for: .session)
        let devicesFile = try? Data(contentsOf: file)
        let cache = cacheFiles()
        let standard = appDefaults()
        let kept = defaults.persistentDomain(forName: suite) as NSDictionary?

        let devices = manager()
        let store = HubStore { _ in nil }
        try await startDemo(devices, store)
        memory.setDemo(true)
        XCTAssertFalse(memory.isFolded("section:Chats"), "the demo starts with nothing folded")
        memory.setFolded(true, "section:Sessions")
        memory.setLastPart("claude", of: "local/s-1")
        XCTAssertNil(memory.lastMachine(for: .session), "the demo does not know the real machines")
        for start in TrunkMemory.Start.allCases { memory.setLastMachine("demo-box", for: start) }
        XCTAssertTrue(memory.isFolded("section:Sessions"), "folds work in memory")

        let form = NewSessionModel(store: store, lastMachine: nil)
        await form.load()
        form.name = "shopping-list"
        await form.create()
        try await wait("the new session shows") { store.snapshot.sessions.contains { $0.name == "shopping-list" } }

        devices.leaveDemo(on: store)
        memory.setDemo(false)

        XCTAssertTrue(memory.isFolded("section:Chats"))
        XCTAssertFalse(memory.isFolded("section:Sessions"), "the demo's folds are gone")
        XCTAssertNil(memory.lastPart(of: "local/s-1"))
        XCTAssertEqual(memory.lastMachine(for: .session), "studio")
        XCTAssertNil(memory.lastMachine(for: .terminal))
        XCTAssertEqual(try? Data(contentsOf: file), devicesFile)
        XCTAssertEqual(cacheFiles(), cache)
        XCTAssertEqual(appDefaults(), standard)
        XCTAssertEqual(defaults.persistentDomain(forName: suite) as NSDictionary?, kept)
    }

    private func cacheFiles() -> [String] {
        let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("hub")
        return ((try? FileManager.default.contentsOfDirectory(atPath: caches.path)) ?? []).sorted()
    }

    private func appDefaults() -> NSDictionary? {
        Bundle.main.bundleIdentifier.flatMap { UserDefaults.standard.persistentDomain(forName: $0) } as NSDictionary?
    }
}
