import ImageIO
import UIKit
import UniformTypeIdentifiers

/// What the phone decides about a file before it goes to the daemon. The desktop sends the picked file as it is and the daemon hands the
/// agent's CLI the formats it reads as images (png, jpg, gif, webp, bmp), so a photo in any other format (HEIC, TIFF) is converted here.
enum AttachmentRules {
    /// The formats the daemon treats as images, as the desktop's `is_image` lists them.
    static let imageExtensions: Set<String> = ["png", "jpg", "jpeg", "gif", "webp", "bmp"]

    static func isImage(name: String) -> Bool {
        imageExtensions.contains((name as NSString).pathExtension.lowercased())
    }

    /// Why a file of this size cannot be attached, in the desktop's words, or nil.
    static func refusal(name: String, bytes: Int64, limit: Int64) -> String? {
        guard bytes > limit else { return nil }
        let mb: (Int64) -> Int64 = { ($0 + 1024 * 1024 - 1) / (1024 * 1024) }
        return "\(name) is \(mb(bytes)) MB; attachments take files up to \(limit / 1024 / 1024) MB"
    }

    /// `name` unless it is taken, else "name 2.ext", "name 3.ext" and so on, so two chips never look the same.
    static func uniqueName(_ name: String, taken: [String]) -> String {
        guard taken.contains(name) else { return name }
        let base = (name as NSString).deletingPathExtension
        let ext = (name as NSString).pathExtension
        var n = 2
        while true {
            let candidate = ext.isEmpty ? "\(base) \(n)" : "\(base) \(n).\(ext)"
            if !taken.contains(candidate) { return candidate }
            n += 1
        }
    }

    /// The Photos library gives no file name, so a photo is named by when it was picked.
    static func photoName(at date: Date, ext: String) -> String {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = "yyyyMMdd-HHmmss"
        return "photo-\(format.string(from: date)).\(ext)"
    }

    /// The bytes to send for a picked photo and their extension. PNG, JPEG, GIF and WebP go as picked (a GIF stays animated); anything
    /// else is re-encoded as PNG when it has transparency and as JPEG otherwise. Nil when the data is not an image.
    static func photo(from data: Data) -> (data: Data, ext: String)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil), let type = CGImageSourceGetType(source) as String? else { return nil }
        switch UTType(type) {
        case .some(.png): return (data, "png")
        case .some(.jpeg): return (data, "jpg")
        case .some(.gif): return (data, "gif")
        case .some(.webP): return (data, "webp")
        default: break
        }
        guard let image = UIImage(data: data) else { return nil }
        if hasAlpha(image), let png = image.pngData() { return (png, "png") }
        // 0.9 keeps text in a screenshot legible while the file stays far smaller than the HEIC's PNG.
        return image.jpegData(compressionQuality: 0.9).map { ($0, "jpg") }
    }

    private static func hasAlpha(_ image: UIImage) -> Bool {
        switch image.cgImage?.alphaInfo {
        case .some(.first), .some(.last), .some(.premultipliedFirst), .some(.premultipliedLast), .some(.alphaOnly): true
        default: false
        }
    }

    /// A small picture for a chip, decoded at its size so a 12 MP photo does not sit in memory for a 56 pt square.
    static func thumbnail(from data: Data, maxPixel: Int = 192) -> UIImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary).map { UIImage(cgImage: $0) }
    }
}
