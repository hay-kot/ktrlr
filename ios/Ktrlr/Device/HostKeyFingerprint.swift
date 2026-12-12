import CryptoKit
import Foundation

/// The `SHA256:...` fingerprint ssh prints for a host key, from the `type base64` form the core pins.
enum HostKeyFingerprint {
    static func sha256(openssh: String) -> String? {
        let fields = openssh.split(separator: " ")
        guard fields.count >= 2, let blob = Data(base64Encoded: String(fields[1])) else { return nil }
        let digest = Data(SHA256.hash(data: blob)).base64EncodedString().replacingOccurrences(of: "=", with: "")
        return "SHA256:\(digest)"
    }
}
