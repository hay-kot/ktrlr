import CoreText
import UIKit

/// The monospaced font at one size and the cell it makes. Cell sizes are whole device pixels, so backgrounds, box drawing and
/// block characters of neighbouring cells meet with no seam.
struct TerminalMetrics {
    static let sizeRange: ClosedRange<CGFloat> = 9...24
    static let defaultSize: CGFloat = 13

    let fontSize: CGFloat
    let scale: CGFloat
    let regular: UIFont
    let cellWidth: CGFloat
    let cellHeight: CGFloat
    /// Distance from the top of a cell to the text baseline.
    let baseline: CGFloat
    /// Added after every glyph so the font's advance fills the whole-pixel cell width.
    let kern: CGFloat

    init(fontSize: CGFloat, scale: CGFloat) {
        let size = Self.clamp(fontSize)
        let scale = max(1, scale)
        self.fontSize = size
        self.scale = scale
        regular = UIFont(name: "Menlo-Regular", size: size) ?? .monospacedSystemFont(ofSize: size, weight: .regular)
        let ct = regular as CTFont
        var glyph = CTFontGetGlyphWithName(ct, "M" as CFString)
        var advance = CGSize.zero
        CTFontGetAdvancesForGlyphs(ct, .horizontal, &glyph, &advance, 1)
        cellWidth = (advance.width * scale).rounded() / scale
        kern = cellWidth - advance.width
        let ascent = CTFontGetAscent(ct)
        let descent = CTFontGetDescent(ct)
        cellHeight = ((ascent + descent + CTFontGetLeading(ct)) * scale).rounded(.up) / scale
        baseline = ((cellHeight - ascent - descent) / 2 * scale).rounded() / scale + ascent
    }

    static func clamp(_ size: CGFloat) -> CGFloat {
        min(max(size.rounded(), sizeRange.lowerBound), sizeRange.upperBound)
    }

    /// Whole cells that fit in `size`.
    func grid(in size: CGSize) -> (cols: UInt16, rows: UInt16) {
        (UInt16(clamping: max(2, Int(size.width / cellWidth))), UInt16(clamping: max(1, Int(size.height / cellHeight))))
    }

    /// The cell under a point, kept inside a grid of `cols` by `rows`.
    func cell(at point: CGPoint, cols: Int, rows: Int) -> (col: Int, row: Int) {
        (min(max(0, Int((point.x / cellWidth).rounded(.down))), max(0, cols - 1)), min(max(0, Int((point.y / cellHeight).rounded(.down))), max(0, rows - 1)))
    }

    func font(bold: Bool, italic: Bool) -> CTFont {
        var traits: UIFontDescriptor.SymbolicTraits = []
        if bold { traits.insert(.traitBold) }
        if italic { traits.insert(.traitItalic) }
        guard !traits.isEmpty, let descriptor = regular.fontDescriptor.withSymbolicTraits(traits) else { return regular as CTFont }
        return UIFont(descriptor: descriptor, size: fontSize) as CTFont
    }
}

/// The font size the person chose, kept across launches.
enum TerminalFontSize {
    static let key = "terminal.fontSize"

    static func load(_ defaults: UserDefaults = .standard) -> CGFloat {
        let stored = defaults.double(forKey: key)
        return stored == 0 ? TerminalMetrics.defaultSize : TerminalMetrics.clamp(CGFloat(stored))
    }

    static func save(_ size: CGFloat, _ defaults: UserDefaults = .standard) {
        defaults.set(Double(TerminalMetrics.clamp(size)), forKey: key)
    }
}
