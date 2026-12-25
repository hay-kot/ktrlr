import CryptoKit
import Foundation
import KtrlrCore
import LocalAuthentication
import Security
import UIKit

/// This install's one ssh key: P-256, in the Secure Enclave on a device and a Keychain software key on the simulator, which has no
/// Secure Enclave. It signs for the Rust hub (`KeySigner`) and never exports a private key. The Secure Enclave key's own handle (an
/// encrypted blob only this device's enclave can use) is what the Keychain holds.
///
/// A new Secure Enclave key needs the person (`.userPresence`: biometry or passcode) for every signature. It signs with the
/// LAContext from `KeyAuthentication`, which the app lock fills when it unlocks, so one unlock covers the connect without a second
/// prompt; with no hub saved there is no unlock, so the first signature asks, and the ones after it reuse that answer. While the app is
/// locked or in the background such a key fails and does not ask. A key made before this had no access control and keeps working
/// unprompted: a new key would change the public key and the hub would need it again.
final class KeyStore: KeySigner, @unchecked Sendable {
    static let defaultService = "app.ktrlr.ios.device-key"

    enum Failure: Error, LocalizedError, Equatable {
        case keychain(OSStatus)
        case unreadable
        case enclave(String)

        var errorDescription: String? {
            switch self {
            case .keychain(let status): "The Keychain refused the device key (\(status))."
            case .unreadable: "The saved device key cannot be read."
            case .enclave(let message): "The Secure Enclave could not make the device key: \(message)"
            }
        }
    }

    private enum Key {
        /// The handle is loaded with the context at signing time, not here, so the unlock that happens later is the one used.
        case enclave(publicKey: P256.Signing.PublicKey, handle: Data)
        case software(P256.Signing.PrivateKey)

        var publicKey: P256.Signing.PublicKey {
            switch self {
            case .enclave(let publicKey, _): publicKey
            case .software(let key): key.publicKey
            }
        }
    }

    private let key: Key
    /// The comment of the authorized_keys line, so the person can tell this phone's key apart on the hub.
    let comment: String
    let usesSecureEnclave: Bool
    private let authentication: KeyAuthentication

    /// Loads the key saved under `service`, or makes and saves one. `useSecureEnclave` is a device-only choice: a key's kind is fixed
    /// when it is made, so a Keychain that holds the other kind is a different account and gets its own key.
    @MainActor init(service: String = KeyStore.defaultService, comment: String = KeyStore.defaultComment(), useSecureEnclave: Bool = KeyStore.secureEnclaveInUse, authentication: KeyAuthentication = KeyAuthentication()) throws {
        self.comment = comment
        self.authentication = authentication
        usesSecureEnclave = useSecureEnclave
        let account = useSecureEnclave ? "secure-enclave" : "software"
        if let saved = try Keychain.read(service: service, account: account) {
            do {
                key = useSecureEnclave ? .enclave(publicKey: try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: saved).publicKey, handle: saved) : .software(try P256.Signing.PrivateKey(x963Representation: saved))
            } catch {
                throw Failure.unreadable
            }
        } else if useSecureEnclave {
            let made: SecureEnclave.P256.Signing.PrivateKey
            do {
                made = try SecureEnclave.P256.Signing.PrivateKey(accessControl: try Self.userPresenceAccessControl())
            } catch {
                throw Failure.enclave(error.localizedDescription)
            }
            try Keychain.write(made.dataRepresentation, service: service, account: account)
            key = .enclave(publicKey: made.publicKey, handle: made.dataRepresentation)
        } else {
            let made = P256.Signing.PrivateKey()
            try Keychain.write(made.x963Representation, service: service, account: account)
            key = .software(made)
        }
    }

    /// Biometry or the passcode, on this device only, and only while the phone has a passcode.
    private static func userPresenceAccessControl() throws -> SecAccessControl {
        var error: Unmanaged<CFError>?
        guard let control = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, [.privateKeyUsage, .userPresence], &error) else {
            throw error?.takeRetainedValue() ?? Failure.enclave("no access control")
        }
        return control
    }

    /// Removes the saved key, so the next `KeyStore` makes a new one. Tests use it; the app never calls it.
    static func delete(service: String) {
        Keychain.delete(service: service, account: "secure-enclave")
        Keychain.delete(service: service, account: "software")
    }

    /// The simulator reports a Secure Enclave on some hosts but cannot keep its key handle without a Keychain entitlement, and its keys are
    /// throwaway, so it always takes the software key.
    static var secureEnclaveInUse: Bool {
        #if targetEnvironment(simulator)
        false
        #else
        SecureEnclave.isAvailable
        #endif
    }

    @MainActor static func defaultComment() -> String {
        let name = UIDevice.current.name.lowercased().map { $0.isLetter || $0.isNumber ? String($0) : "-" }.joined()
        return "ktrlr-\(name)"
    }

    // MARK: KeySigner

    /// The public key in ssh wire format: the algorithm, the curve and the uncompressed point, each a length-prefixed string.
    func publicKeyBlob() -> Data {
        var blob = Data()
        for field in [Data("ecdsa-sha2-nistp256".utf8), Data("nistp256".utf8), key.publicKey.x963Representation] {
            withUnsafeBytes(of: UInt32(field.count).bigEndian) { blob.append(contentsOf: $0) }
            blob.append(field)
        }
        return blob
    }

    /// Raw r||s over `data`: the key hashes it with SHA-256 itself, and the Rust side builds the ssh signature from the 64 bytes.
    func sign(data: Data) throws -> Data {
        do {
            switch key {
            case .enclave(_, let handle):
                let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: handle, authenticationContext: authentication.forSigning())
                return try key.signature(for: data).rawRepresentation
            case .software(let key): return try key.signature(for: data).rawRepresentation
            }
        } catch {
            throw SignError.Failed(message: error.localizedDescription)
        }
    }

    // MARK: What the person copies

    /// The line for the hub's authorized_keys: `ecdsa-sha2-nistp256 AAAA... ktrlr-<device name>`.
    var authorizedKeysLine: String {
        "ecdsa-sha2-nistp256 \(publicKeyBlob().base64EncodedString()) \(comment)"
    }

    /// The command that adds the key on the hub. The comment holds only letters, digits and hyphens, so the quotes are safe.
    var addCommand: String {
        "mkdir -p ~/.ssh && echo '\(authorizedKeysLine)' >> ~/.ssh/authorized_keys"
    }

    /// What the Settings row says about where the private key lives.
    var kindDescription: String {
        usesSecureEnclave ? "Secure Enclave" : "software key, simulator only"
    }
}

/// Where the key material lives. The Keychain, except for the software key when the app has no Keychain entitlement: an unsigned
/// simulator build gets errSecMissingEntitlement, and the throwaway simulator key goes to a protected file instead. A signed
/// build writes no such file but still reads one an unsigned install left, and the Secure Enclave handle always needs the Keychain.
private enum Keychain {
    private static func query(_ service: String, _ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service, kSecAttrAccount as String: account]
    }

    private static func file(_ service: String, _ account: String) -> URL? {
        guard account == "software" else { return nil }
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("device-key", isDirectory: true).appendingPathComponent("\(service).\(account)")
    }

    static func read(service: String, account: String) throws -> Data? {
        var request = query(service, account)
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &result)
        switch status {
        case errSecSuccess: return result as? Data
        case errSecItemNotFound: return try file(service, account).flatMap { try? Data(contentsOf: $0) }
        case errSecMissingEntitlement:
            guard let url = file(service, account) else { throw KeyStore.Failure.keychain(status) }
            return try? Data(contentsOf: url)
        default: throw KeyStore.Failure.keychain(status)
        }
    }

    static func write(_ data: Data, service: String, account: String) throws {
        var item = query(service, account)
        item[kSecValueData as String] = data
        // ThisDeviceOnly: the key never leaves this phone through a backup or iCloud Keychain.
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecMissingEntitlement, let url = file(service, account) {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try data.write(to: url, options: [.atomic, .completeFileProtection])
            var excluded = URLResourceValues()
            excluded.isExcludedFromBackup = true
            var target = url
            try target.setResourceValues(excluded)
            return
        }
        guard status == errSecSuccess else { throw KeyStore.Failure.keychain(status) }
    }

    static func delete(service: String, account: String) {
        SecItemDelete(query(service, account) as CFDictionary)
        if let url = file(service, account) { try? FileManager.default.removeItem(at: url) }
    }
}
