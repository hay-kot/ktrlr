import CryptoKit
import Foundation
import Security

/// The keys that notes are sealed with, one per saved device, in the Keychain group the app shares with the notification service
/// extension. There is no file fallback: the extension could not read it, so a build without the entitlement has no push.
struct PushKeyStore: Sendable {
    static let defaultService = "app.ktrlr.ios.note-key"
    static let keyBytes = 32

    struct Failure: Error, Equatable {
        let status: OSStatus
    }

    var service = PushKeyStore.defaultService
    /// The full group name, team prefix included, from the build settings. Named on every call: without it a new item lands in
    /// the app's own group, which the extension cannot read.
    var group = Bundle.main.object(forInfoDictionaryKey: "KtrlrNoteKeyGroup") as? String ?? ""

    private func query(_ device: UUID? = nil) -> [String: Any] {
        var query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccessGroup as String: group]
        query[kSecAttrAccount as String] = device?.uuidString
        return query
    }

    func key(for device: UUID) throws -> Data? {
        var request = query(device)
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &result)
        switch status {
        case errSecSuccess: return result as? Data
        case errSecItemNotFound: return nil
        default: throw Failure(status: status)
        }
    }

    /// The device's key, made and saved on first use.
    func makeKey(for device: UUID) throws -> Data {
        if let saved = try key(for: device) { return saved }
        let made = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        try save(made, for: device)
        return made
    }

    func save(_ key: Data, for device: UUID) throws {
        delete(device)
        var item = query(device)
        item[kSecValueData as String] = key
        // A note can arrive while the phone is locked.
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        guard status == errSecSuccess else { throw Failure(status: status) }
    }

    /// Every saved key. Empty when there is none or the Keychain cannot be read, as before the first unlock.
    func keys() -> [Data] {
        var request = query()
        request[kSecReturnData as String] = true
        // The Keychain refuses data for several passwords unless their attributes are asked for too.
        request[kSecReturnAttributes as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: CFTypeRef?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess, let items = result as? [[String: Any]] else { return [] }
        return items.compactMap { $0[kSecValueData as String] as? Data }
    }

    func delete(_ device: UUID) {
        SecItemDelete(query(device) as CFDictionary)
    }
}
