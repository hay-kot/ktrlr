import CryptoKit
import Foundation
import UserNotifications

/// What the daemon sealed for this phone (`docs/ktrl-protocol.md`). Shared by the app and the notification service
/// extension, which links no Rust.
struct PushNote: Decodable, Equatable {
    static let version = 1
    private static let additionalData = Data("ktrlr-push-1".utf8)

    let v: Int
    let title: String
    let body: String
    let target: PushNoteTarget

    private enum Keys: String, CodingKey { case v, title, body }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Keys.self)
        v = try values.decode(Int.self, forKey: .v)
        title = try values.decode(String.self, forKey: .title)
        body = try values.decode(String.self, forKey: .body)
        target = try PushNoteTarget(from: decoder)
    }

    /// The extension is not told which hub sent a note, so every saved key is tried. Nil when none opens it, or for a version
    /// this build does not know.
    static func open(_ sealed: String, keys: [Data]) -> PushNote? {
        guard let combined = Data(base64Encoded: sealed), let box = try? AES.GCM.SealedBox(combined: combined) else { return nil }
        for key in keys {
            guard let plain = try? AES.GCM.open(box, using: SymmetricKey(data: key), authenticating: additionalData) else { continue }
            guard let note = try? JSONDecoder().decode(PushNote.self, from: plain), note.v == version else { return nil }
            return note
        }
        return nil
    }

    /// The notification as it should show. Any failure keeps what arrived: the relay's fixed text.
    static func content(for arrived: UNNotificationContent, keys: [Data]) -> UNNotificationContent {
        guard let sealed = arrived.userInfo["note"] as? String, let note = open(sealed, keys: keys),
              let content = arrived.mutableCopy() as? UNMutableNotificationContent
        else { return arrived }
        content.title = note.title
        content.body = note.body
        content.threadIdentifier = note.target.threadIdentifier
        return content
    }
}

/// What a note is about, by the machine's name on the hub and ids without a machine prefix. It is read only from the sealed
/// note, so nobody can route the app with a field of their own.
struct PushNoteTarget: Decodable, Equatable {
    var machine: String
    var session: String?
    var agent: String?
    var terminal: String?
    /// The row of the hub's history that the note is about.
    var notification: Int64?

    init(machine: String, session: String? = nil, agent: String? = nil, terminal: String? = nil, notification: Int64? = nil) {
        self.machine = machine
        self.session = session
        self.agent = agent
        self.terminal = terminal
        self.notification = notification
    }

    /// An agent or a terminal that waits. Anything else, such as a pull request, waits until its row is read.
    var namesPart: Bool { agent?.isEmpty == false || terminal?.isEmpty == false }

    /// Notes of one session stack together, and so do those of a terminal outside any session.
    var threadIdentifier: String {
        [machine, session ?? terminal].compactMap { $0 }.joined(separator: "/")
    }
}
