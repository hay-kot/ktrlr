import Foundation
import Observation

/// What the phone remembers about the tree: what the person folded or opened, the part of each session they used last, and the
/// machine they last started something on.
@MainActor @Observable
final class TrunkMemory {
    static let foldsKey = "trunk.folds"
    static let partsKey = "trunk.lastParts"

    enum Start: String, CaseIterable {
        case session = "newSession.machine"
        case terminal = "newTerminal.machine"
    }

    private let saved: UserDefaults
    /// Nil in the demo, where everything here lives in memory only.
    private var defaults: UserDefaults?
    private var folds: [String: Bool] = [:]
    private var parts: [String: String] = [:]
    private var machines: [Start: String] = [:]

    init(defaults: UserDefaults = .standard) {
        saved = defaults
        setDemo(false)
    }

    /// The demo starts with nothing folded, and leaving it brings back what was saved.
    func setDemo(_ demo: Bool) {
        defaults = demo ? nil : saved
        folds = defaults?.dictionary(forKey: Self.foldsKey) as? [String: Bool] ?? [:]
        parts = defaults?.dictionary(forKey: Self.partsKey) as? [String: String] ?? [:]
        machines = [:]
        for start in Start.allCases {
            machines[start] = defaults?.string(forKey: start.rawValue)
        }
    }

    /// `key` is a session's id, `section:<title>` or `stopped:<group id>`. `byDefault` holds until the person says otherwise.
    func isFolded(_ key: String, byDefault: Bool = false) -> Bool {
        folds[key] ?? byDefault
    }

    func setFolded(_ folded: Bool, _ key: String) {
        folds[key] = folded
        defaults?.set(folds, forKey: Self.foldsKey)
    }

    func lastPart(of session: String) -> String? {
        parts[session]
    }

    func setLastPart(_ part: String, of session: String) {
        guard parts[session] != part else { return }
        parts[session] = part
        defaults?.set(parts, forKey: Self.partsKey)
    }

    func lastMachine(for start: Start) -> String? {
        machines[start]
    }

    func setLastMachine(_ machine: String, for start: Start) {
        machines[start] = machine
        defaults?.set(machine, forKey: start.rawValue)
    }
}
