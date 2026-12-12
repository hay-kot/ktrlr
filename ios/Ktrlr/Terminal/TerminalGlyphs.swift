import CoreText
import KtrlrCore
import UIKit

/// Draws the characters of one run into its cells. Text goes through Core Text with the system's font fallback (CJK, colour
/// emoji); characters that fill their cell are drawn as shapes so neighbouring cells meet without a gap.
@MainActor
struct TerminalGlyphs {
    let metrics: TerminalMetrics
    let sprites: SpriteCache

    func draw(_ run: TermRun, x: CGFloat, top: CGFloat, in context: CGContext) {
        let color = UIColor(rgb: run.fg).cgColor
        let font = metrics.font(bold: run.bold, italic: run.italic)
        context.saveGState()
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        var cellX = x
        var segment = ""
        var segmentX = x
        func flush() {
            guard !segment.isEmpty else { return }
            drawLine(segment, font: font, color: color, kern: metrics.kern, at: CGPoint(x: segmentX, y: top + metrics.baseline), in: context)
            segment = ""
        }
        let wide = run.cols == 2 && run.text.count == 1
        for character in run.text {
            if character.isASCII && !wide {
                if segment.isEmpty { segmentX = cellX }
                segment.append(character)
            } else {
                flush()
                drawCell(character, cells: wide ? 2 : 1, x: cellX, top: top, font: font, color: color, in: context)
            }
            cellX += metrics.cellWidth * (wide ? 2 : 1)
        }
        flush()
        context.restoreGState()
        drawDecorations(run, x: x, top: top, color: color, in: context)
    }

    private func drawLine(_ text: String, font: CTFont, color: CGColor, kern: CGFloat, at point: CGPoint, in context: CGContext) {
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): color,
            NSAttributedString.Key(kCTKernAttributeName as String): kern,
        ]
        context.textPosition = point
        CTLineDraw(CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes)), context)
    }

    private func drawCell(_ character: Character, cells: Int, x: CGFloat, top: CGFloat, font: CTFont, color: CGColor, in context: CGContext) {
        let cell = CGSize(width: metrics.cellWidth * CGFloat(cells), height: metrics.cellHeight)
        switch sprites.sprite(for: character) {
        case .font:
            break
        case .lines(let up, let right, let down, let left):
            fill(SpriteGeometry.lineRects(weights: [up, right, down, left], cell: cell, scale: metrics.scale), x: x, top: top, color: color, alpha: 1, in: context)
            return
        case .blocks(let rects, let alpha):
            fill(SpriteGeometry.blockRects(rects, cell: cell, scale: metrics.scale), x: x, top: top, color: color, alpha: CGFloat(alpha), in: context)
            return
        case .braille(let dots):
            context.saveGState()
            context.setFillColor(color)
            for dot in SpriteGeometry.brailleDots(dots, cell: cell) {
                context.fillEllipse(in: dot.offsetBy(dx: x, dy: top))
            }
            context.restoreGState()
            return
        }
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): color,
        ]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: String(character), attributes: attributes))
        let width = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
        // A fallback font's glyph can be wider than its cells (emoji); shrink it into them, and centre a narrower one.
        let squeeze = width > cell.width ? cell.width / width : 1
        let offset = cells == 2 ? (cell.width - width * squeeze) / 2 : 0
        context.saveGState()
        context.translateBy(x: x + offset, y: top + metrics.baseline)
        context.scaleBy(x: squeeze, y: 1)
        context.textPosition = .zero
        CTLineDraw(line, context)
        context.restoreGState()
    }

    private func fill(_ rects: [CGRect], x: CGFloat, top: CGFloat, color: CGColor, alpha: CGFloat, in context: CGContext) {
        context.saveGState()
        context.setFillColor(color)
        context.setAlpha(alpha)
        for rect in rects {
            context.fill(rect.offsetBy(dx: x, dy: top))
        }
        context.restoreGState()
    }

    private func drawDecorations(_ run: TermRun, x: CGFloat, top: CGFloat, color: CGColor, in context: CGContext) {
        guard run.underline != 0 || run.strike else { return }
        context.setStrokeColor(color)
        context.setLineWidth(1)
        let width = CGFloat(run.cols) * metrics.cellWidth
        if run.underline != 0 {
            let y = top + metrics.cellHeight - 1.5
            context.move(to: CGPoint(x: x, y: y))
            context.addLine(to: CGPoint(x: x + width, y: y))
        }
        if run.strike {
            let y = top + metrics.cellHeight / 2
            context.move(to: CGPoint(x: x, y: y))
            context.addLine(to: CGPoint(x: x + width, y: y))
        }
        context.strokePath()
    }
}

/// Asks the core how to draw a character once, and remembers. Only the box, block and braille ranges are worth the call.
@MainActor
final class SpriteCache {
    private var known: [Character: TermSprite] = [:]

    func sprite(for character: Character) -> TermSprite {
        if let cached = known[character] { return cached }
        let sprite: TermSprite = Self.mayBeSprite(character) ? termSprite(text: String(character)) : .font
        known[character] = sprite
        return sprite
    }

    private static func mayBeSprite(_ character: Character) -> Bool {
        guard character.unicodeScalars.count == 1, let scalar = character.unicodeScalars.first else { return false }
        return (0x2500...0x259F).contains(scalar.value) || (0x2800...0x28FF).contains(scalar.value)
    }
}
