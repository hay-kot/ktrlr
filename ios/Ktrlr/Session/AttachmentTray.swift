import KtrlrCore
import PhotosUI
import SwiftUI

/// The files of the message being written, until Send. Like the desktop's chips they stay on the device until Send, which uploads
/// each to the session's machine and then sends the message with their paths there. A failed send keeps the tray, and a file that
/// already went up keeps its path, so Send again does not upload it twice.
@MainActor @Observable
final class AttachmentTray {
    struct Item: Identifiable, Equatable {
        let id = UUID()
        let name: String
        let data: Data
        let isImage: Bool
        let thumbnail: UIImage?
        /// The file's path on the session's machine, once uploaded.
        var path: String?
        var uploading = false
    }

    private(set) var items: [Item] = []
    /// Picks still being read from the Photos library or the file system.
    private(set) var loading = 0
    private(set) var problem: String?
    private let limit: Int64

    init(limit: Int64 = Int64(maxAttachmentBytes())) {
        self.limit = limit
    }

    var isEmpty: Bool { items.isEmpty }
    var paths: [String] { items.compactMap(\.path) }
    var pending: [Item] { items.filter { $0.path == nil } }

    @discardableResult
    func add(name: String, data: Data) -> Bool {
        if let refusal = AttachmentRules.refusal(name: name, bytes: Int64(data.count), limit: limit) {
            report(refusal)
            return false
        }
        let unique = AttachmentRules.uniqueName(name, taken: items.map(\.name))
        let image = AttachmentRules.isImage(name: unique)
        items.append(Item(name: unique, data: data, isImage: image, thumbnail: image ? AttachmentRules.thumbnail(from: data) : nil))
        return true
    }

    /// Adds a picked photo, converted to a format the agent reads.
    func addPhoto(data: Data, at date: Date = Date()) {
        guard let photo = AttachmentRules.photo(from: data) else {
            report("A picked photo could not be read")
            return
        }
        add(name: AttachmentRules.photoName(at: date, ext: photo.ext), data: photo.data)
    }

    func report(_ words: String) {
        problem = problem.map { $0 + "\n" + words } ?? words
    }

    func remove(_ id: Item.ID) {
        items.removeAll { $0.id == id }
        problem = nil
    }

    func dismissProblem() {
        problem = nil
    }

    func clear() {
        items = []
        problem = nil
    }

    func setUploading(_ id: Item.ID, _ on: Bool) {
        guard let at = items.firstIndex(where: { $0.id == id }) else { return }
        items[at].uploading = on
    }

    func setPath(_ id: Item.ID, _ path: String) {
        guard let at = items.firstIndex(where: { $0.id == id }) else { return }
        items[at].path = path
        items[at].uploading = false
    }

    func stopUploading() {
        for at in items.indices { items[at].uploading = false }
    }

    func load(photos: [PhotosPickerItem]) async {
        problem = nil
        loading += photos.count
        for photo in photos {
            defer { loading -= 1 }
            do {
                if let data = try await photo.loadTransferable(type: Data.self) {
                    // Decoding and re-encoding a photo takes long enough to show.
                    let prepared = await Task.detached { AttachmentRules.photo(from: data) }.value
                    if let prepared {
                        add(name: AttachmentRules.photoName(at: Date(), ext: prepared.ext), data: prepared.data)
                    } else {
                        report("A picked photo could not be read")
                    }
                }
            } catch {
                report("A picked photo could not be read: \(error.localizedDescription)")
            }
        }
    }

    func load(files: [URL]) async {
        problem = nil
        loading += files.count
        for url in files {
            defer { loading -= 1 }
            let name = url.lastPathComponent
            let limit = limit
            do {
                let data = try await Task.detached { try Self.read(url, limit: limit) }.value
                add(name: name, data: data)
            } catch let failure as ReadFailure {
                report(failure.words(name, limit: limit))
            } catch {
                report("\(name): \(error.localizedDescription)")
            }
        }
    }

    enum ReadFailure: Error {
        case folder
        case tooBig(Int64)

        func words(_ name: String, limit: Int64) -> String {
            switch self {
            case .folder: "\(name) is a folder; pick its files instead"
            case .tooBig(let bytes): AttachmentRules.refusal(name: name, bytes: bytes, limit: limit) ?? name
            }
        }
    }

    /// Reads a picked file inside its security scope. The size is checked before the read, so a huge file is refused without loading it.
    nonisolated private static func read(_ url: URL, limit: Int64) throws -> Data {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.isDirectoryKey, .fileSizeKey])
        if values.isDirectory == true { throw ReadFailure.folder }
        let size = Int64(values.fileSize ?? 0)
        if size > limit { throw ReadFailure.tooBig(size) }
        return try Data(contentsOf: url, options: .mappedIfSafe)
    }
}
