import Foundation

/// Where a hub keeps its last snapshot: one file per hub, in the caches folder with complete file protection.
enum HubCache {
    static func path(for key: String) -> String? {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else { return nil }
        let folder = caches.appendingPathComponent("hub", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete])
        let name = key.map { $0.isLetter || $0.isNumber ? String($0) : "-" }.joined()
        return folder.appendingPathComponent("snapshot-\(name).json").path
    }

    static func remove(for key: String) {
        if let path = path(for: key) { try? FileManager.default.removeItem(atPath: path) }
    }
}
