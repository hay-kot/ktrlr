import Security
import XCTest

@testable import Ktrlr

/// Runs in the signed Simulator build: the group is the real one that the extension reads.
final class PushKeyStoreTests: XCTestCase {
    private let store = PushKeyStore(service: "app.ktrlr.ios.note-key.test-\(UUID().uuidString)")
    private let first = UUID()
    private let second = UUID()

    override func tearDown() {
        store.delete(first)
        store.delete(second)
    }

    func testItKeepsOneKeyPerDeviceUntilItIsDeleted() throws {
        XCTAssertNil(try store.key(for: first))
        XCTAssertEqual(store.keys(), [])

        let key = try store.makeKey(for: first)
        XCTAssertEqual(key.count, PushKeyStore.keyBytes)
        XCTAssertEqual(try store.makeKey(for: first), key)
        XCTAssertEqual(try store.key(for: first), key)
        let other = try store.makeKey(for: second)
        XCTAssertNotEqual(other, key)
        XCTAssertEqual(Set(store.keys()), [key, other])

        let replaced = Data(repeating: 3, count: PushKeyStore.keyBytes)
        try store.save(replaced, for: first)
        XCTAssertEqual(Set(store.keys()), [replaced, other])

        store.delete(first)
        XCTAssertNil(try store.key(for: first))
        XCTAssertEqual(store.keys(), [other])
    }

    func testAnItemSavedWithoutAGroupStaysOutOfTheSharedOne() throws {
        XCTAssertTrue(store.group.hasSuffix(".shared"), store.group)
        let item: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: store.service, kSecAttrAccount as String: "ungrouped"]
        defer { SecItemDelete(item as CFDictionary) }
        var add = item
        add[kSecValueData as String] = Data([1])
        XCTAssertEqual(SecItemAdd(add as CFDictionary, nil), errSecSuccess)
        var read = item
        read[kSecReturnAttributes as String] = true
        var result: CFTypeRef?
        XCTAssertEqual(SecItemCopyMatching(read as CFDictionary, &result), errSecSuccess)
        let group = try XCTUnwrap((result as? [String: Any])?[kSecAttrAccessGroup as String] as? String)
        XCTAssertEqual(group + ".shared", store.group)
    }
}
