import CoreText
import UIKit

/// The Symbols Nerd Font the desktop bundles (`assets/fonts/SymbolsNerdFont-Regular.ttf`), for the private use codepoints that prompts and
/// file trees draw icons with. No system font has them, and the terminal's own font is not patched.
enum NerdFont {
    static let resource = "SymbolsNerdFont-Regular"

    /// Reference size for glyph measurements; only ratios matter.
    static let referenceSize: CGFloat = 100

    // Read from the file, not registered: a registered family would also win lookups for ordinary text.
    nonisolated(unsafe) private static let descriptor: CTFontDescriptor? = {
        guard let url = Bundle.main.url(forResource: resource, withExtension: "ttf") else { return nil }
        return (CTFontManagerCreateFontDescriptorsFromURL(url as CFURL) as? [CTFontDescriptor])?.first
    }()

    static func font(size: CGFloat) -> CTFont? {
        descriptor.map { CTFontCreateWithFontDescriptor($0, size, nil) }
    }

    /// Unicode private use areas, as the desktop's `is_icon`.
    static func isIcon(_ scalar: Unicode.Scalar) -> Bool {
        (0xE000...0xF8FF).contains(scalar.value) || (0xF0000...0x10FFFD).contains(scalar.value)
    }

    /// The glyph's outline bounds at `referenceSize`, y up, or nil when the font has no glyph for it.
    static func glyphBounds(for scalar: Unicode.Scalar) -> (glyph: CGGlyph, bounds: CGRect)? {
        guard let font = font(size: referenceSize) else { return nil }
        let units = Array(String(scalar).utf16)
        var glyphs = [CGGlyph](repeating: 0, count: units.count)
        guard CTFontGetGlyphsForCharacters(font, units, &glyphs, units.count), glyphs[0] != 0 else { return nil }
        var glyph = glyphs[0]
        var bounds = CGRect.zero
        CTFontGetBoundingRectsForGlyphs(font, .horizontal, &glyph, &bounds, 1)
        return bounds.isEmpty ? nil : (glyph, bounds)
    }

    struct Fit: Equatable {
        /// Font size as a multiple of `referenceSize`.
        var scale: CGFloat
        /// Where the glyph's origin goes, from the cell's left edge and top.
        var originX: CGFloat
        var baseline: CGFloat
    }

    /// Centres an icon in its cell, as tall as fits. With `room` of 2 (a space follows) it may run into the next cell, up to about
    /// a cell and a half, so it does not touch the next word. The desktop's `fallback_icon` does the same.
    static func fit(bounds: CGRect, cell: CGSize, room: Int) -> Fit {
        let width = cell.width * CGFloat(room)
        let gw = max(bounds.width, 1)
        let gh = max(bounds.height, 1)
        let scale = min(width * (room > 1 ? 0.75 : 0.9) / gw, cell.height * 0.72 / gh)
        let originX = max((cell.width - gw * scale) / 2, 0) - bounds.minX * scale
        let baseline = (cell.height - gh * scale) / 2 + bounds.maxY * scale
        return Fit(scale: scale, originX: originX, baseline: baseline)
    }
}

/// Powerline separators (U+E0B0..E0BF), drawn as shapes that fill the cell exactly like the desktop (`src/sprites.rs`): a font that has
/// them rarely matches the cell, so the edges would show a seam.
enum Powerline {
    static func contains(_ scalar: Unicode.Scalar) -> Bool { (0xE0B0...0xE0BF).contains(scalar.value) }

    /// Even codepoints are filled shapes, odd ones outlines.
    static func isSolid(_ scalar: Unicode.Scalar) -> Bool { scalar.value.isMultiple(of: 2) }

    /// Stroke width for the outline shapes.
    static func lineWidth(cellWidth: CGFloat, scale: CGFloat) -> CGFloat { max((cellWidth / 8 * scale).rounded() / scale, 1 / scale) }

    /// The shape in `cell`. A solid shape reaches a device pixel past its cell's sides so its flat edge meets the neighbour's
    /// colour without an anti-aliased seam.
    static func path(for scalar: Unicode.Scalar, in cell: CGRect, scale: CGFloat) -> CGPath {
        let solid = isSolid(scalar)
        let ext = solid ? 1 / scale : 0
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: cell.minX + x * cell.width + (x - 0.5) * 2 * ext, y: cell.minY + y * cell.height)
        }
        // Half an ellipse as two cubic arcs.
        let k: CGFloat = 0.552_284_8
        let path = CGMutablePath()
        func polygon(_ points: [CGPoint], close: Bool) {
            path.addLines(between: points)
            if close { path.closeSubpath() }
        }
        switch scalar.value {
        case 0xE0B0, 0xE0B1: polygon([p(0, 0), p(1, 0.5), p(0, 1)], close: solid)
        case 0xE0B2, 0xE0B3: polygon([p(1, 0), p(0, 0.5), p(1, 1)], close: solid)
        case 0xE0B4, 0xE0B5:
            path.move(to: p(0, 0))
            path.addCurve(to: p(1, 0.5), control1: p(k, 0), control2: p(1, 0.5 - k / 2))
            path.addCurve(to: p(0, 1), control1: p(1, 0.5 + k / 2), control2: p(k, 1))
            if solid { path.closeSubpath() }
        case 0xE0B6, 0xE0B7:
            path.move(to: p(1, 0))
            path.addCurve(to: p(0, 0.5), control1: p(1 - k, 0), control2: p(0, 0.5 - k / 2))
            path.addCurve(to: p(1, 1), control1: p(0, 0.5 + k / 2), control2: p(1 - k, 1))
            if solid { path.closeSubpath() }
        case 0xE0B8: polygon([p(0, 0), p(1, 1), p(0, 1)], close: true)
        case 0xE0BA: polygon([p(1, 0), p(1, 1), p(0, 1)], close: true)
        case 0xE0BC: polygon([p(0, 0), p(1, 0), p(0, 1)], close: true)
        case 0xE0BE: polygon([p(0, 0), p(1, 0), p(1, 1)], close: true)
        case 0xE0B9, 0xE0BF: polygon([p(0, 0), p(1, 1)], close: false)
        default: polygon([p(0, 1), p(1, 0)], close: false)
        }
        return path
    }
}
