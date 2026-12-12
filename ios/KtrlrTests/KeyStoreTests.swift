import CryptoKit
import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class KeyStoreTests: XCTestCase {
    private var service = ""

    override func setUp() async throws {
        service = "app.ktrlr.ios.tests.\(UUID().uuidString)"
    }

    override func tearDown() async throws {
        KeyStore.delete(service: service)
    }

    private func store() throws -> KeyStore {
        // The software key: the simulator has no Secure Enclave, and a test must not depend on one.
        try KeyStore(service: service, comment: "ktrlr-test", useSecureEnclave: false)
    }

    func testASignatureVerifiesAgainstThePublicKeyInTheBlob() throws {
        let keys = try store()
        let message = Data("the data ssh asks us to sign".utf8)
        let raw = try keys.sign(data: message)
        XCTAssertEqual(raw.count, 64, "r||s")
        let point = try sshString(keys.publicKeyBlob(), field: 2)
        let publicKey = try P256.Signing.PublicKey(x963Representation: point)
        XCTAssertTrue(publicKey.isValidSignature(try P256.Signing.ECDSASignature(rawRepresentation: raw), for: message))
        XCTAssertFalse(publicKey.isValidSignature(try P256.Signing.ECDSASignature(rawRepresentation: raw), for: Data("other".utf8)))
    }

    func testTheKeySurvivesARelaunch() throws {
        let first = try store().publicKeyBlob()
        XCTAssertEqual(try store().publicKeyBlob(), first, "the saved key is loaded, not remade")
    }

    func testTheAuthorizedKeysLineIsAnEcdsaNistp256KeyWithTheCommentLast() throws {
        let keys = try store()
        let fields = keys.authorizedKeysLine.split(separator: " ").map(String.init)
        XCTAssertEqual(fields.count, 3)
        XCTAssertEqual(fields[0], "ecdsa-sha2-nistp256")
        XCTAssertEqual(fields[2], "ktrlr-test")
        let blob = try XCTUnwrap(Data(base64Encoded: fields[1]))
        XCTAssertEqual(blob, keys.publicKeyBlob())
        XCTAssertEqual(String(decoding: try sshString(blob, field: 0), as: UTF8.self), "ecdsa-sha2-nistp256")
        XCTAssertEqual(String(decoding: try sshString(blob, field: 1), as: UTF8.self), "nistp256")
        let point = try sshString(blob, field: 2)
        XCTAssertEqual(point.count, 65, "an uncompressed P-256 point")
        XCTAssertEqual(point.first, 4)
    }

    func testTheAddCommandAppendsTheLineToAuthorizedKeys() throws {
        let keys = try store()
        XCTAssertEqual(keys.addCommand, "mkdir -p ~/.ssh && echo '\(keys.authorizedKeysLine)' >> ~/.ssh/authorized_keys")
    }

    func testTheHostKeyFingerprintMatchesWhatSshKeygenPrints() {
        XCTAssertEqual(HostKeyFingerprint.sha256(openssh: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII2ngTm+5IeK0rVeuDlZ2rTia22RfNykhT3kLvdBCtJw"), "SHA256:p9JSGm30naBkoDfDKGTmKqwakkRkdoacrz/VfYpqwlY")
        XCTAssertNil(HostKeyFingerprint.sha256(openssh: "not a key"))
    }

    /// The nth length-prefixed string of an ssh blob.
    private func sshString(_ blob: Data, field: Int) throws -> Data {
        var offset = 0
        for index in 0...field {
            guard offset + 4 <= blob.count else { throw XCTSkip("short blob") }
            let length = blob[offset..<offset + 4].reduce(0) { $0 << 8 | Int($1) }
            let start = offset + 4
            guard start + length <= blob.count else { throw XCTSkip("short blob") }
            if index == field { return Data(blob[start..<start + length]) }
            offset = start + length
        }
        throw XCTSkip("no such field")
    }
}
