import Foundation
import Observation

/// What the phone remembers about the tree: what the person folded or opened, and the part of each session they used last.
@MainActor @Observable
final class TrunkMemory {
    static let foldsKey = "trunk.folds"
    static let partsKey = "trunk.lastParts"

    private let defaults: UserDefaults
    private var folds: [String: Bool]
    private var parts: [String: String]

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        folds = defaults.dictionary(forKey: Self.foldsKey) as? [String: Bool] ?? [:]
        parts = defaults.dictionary(forKey: Self.partsKey) as? [String: String] ?? [:]
    }

    /// `key` is a session's id, `section:<title>` or `stopped:<group id>`. `byDefault` holds until the person says otherwise.
    func isFolded(_ key: String, byDefault: Bool = false) -> Bool {
        folds[key] ?? byDefault
    }

    func setFolded(_ folded: Bool, _ key: String) {
        folds[key] = folded
        defaults.set(folds, forKey: Self.foldsKey)
    }

    func lastPart(of session: String) -> String? {
        parts[session]
    }

    func setLastPart(_ part: String, of session: String) {
        guard parts[session] != part else { return }
        parts[session] = part
        defaults.set(parts, forKey: Self.partsKey)
    }
}
