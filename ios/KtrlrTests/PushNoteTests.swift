import CryptoKit
import UserNotifications
import XCTest

@testable import Ktrlr

/// The note the daemon's own test seals, opened as the notification service extension opens it.
final class PushNoteTests: XCTestCase {
    private var key = Data()
    private var sealed = ""
    private var plain = ""

    override func setUpWithError() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "push-note", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: String])
        key = try XCTUnwrap(fixture["key"].flatMap { Data(base64Encoded: $0) })
        sealed = try XCTUnwrap(fixture["sealed"])
        plain = try XCTUnwrap(fixture["plain"])
    }

    private func arrived(_ note: String?) -> UNNotificationContent {
        let content = UNMutableNotificationContent()
        content.title = "Ktrlr"
        content.body = "An agent needs you"
        if let note { content.userInfo = ["note": note] }
        return content
    }

    private func seal(_ text: String, with key: Data) throws -> String {
        let box = try AES.GCM.seal(Data(text.utf8), using: SymmetricKey(data: key), authenticating: Data("ktrlr-push-1".utf8))
        return try XCTUnwrap(box.combined).base64EncodedString()
    }

    private func assertFixedText(_ note: String?, keys: [Data], _ why: String) {
        let shown = PushNote.content(for: arrived(note), keys: keys)
        XCTAssertEqual([shown.title, shown.body], ["Ktrlr", "An agent needs you"], why)
        XCTAssertEqual(shown.userInfo.count, note == nil ? 0 : 1, why)
    }

    func testTheDaemonsNoteOpensToItsPlainText() throws {
        let expected = try JSONDecoder().decode(PushNote.self, from: Data(plain.utf8))
        XCTAssertEqual(PushNote.open(sealed, keys: [key]), expected)

        let shown = PushNote.content(for: arrived(sealed), keys: [Data(repeating: 9, count: 32), key])
        XCTAssertEqual([shown.title, shown.body], ["Fix login", "Needs you"])
        XCTAssertEqual(shown.threadIdentifier, "box/s-1a2b3c4d")
        XCTAssertEqual(PushNote.open(sealed, keys: [key])?.target, PushNoteTarget(machine: "box", session: "s-1a2b3c4d", agent: "claude", terminal: "t7", notification: 12))
        XCTAssertEqual(Array(shown.userInfo.keys), ["note"], "the sealed note is the only thing that routes")
    }

    func testAnythingThatDoesNotOpenKeepsTheFixedText() throws {
        var changed = try XCTUnwrap(Data(base64Encoded: sealed))
        changed[20] ^= 1
        assertFixedText(sealed, keys: [Data(repeating: 9, count: 32)], "a wrong key")
        assertFixedText(sealed, keys: [], "no key")
        assertFixedText(changed.base64EncodedString(), keys: [key], "a changed byte")
        assertFixedText("not base64!", keys: [key], "not a sealed box")
        assertFixedText(nil, keys: [key], "no note")
        assertFixedText(try seal(plain.replacingOccurrences(of: "\"v\":1", with: "\"v\":2"), with: key), keys: [key], "a version this build does not know")
    }
}
