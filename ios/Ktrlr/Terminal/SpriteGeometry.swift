import CoreGraphics
import KtrlrCore

/// The rectangles of box-drawing characters, block elements and braille inside one cell, snapped to device pixels so cells
/// that touch leave no gap. Which characters these are comes from the core (`termSprite`, the desktop's classifier).
enum SpriteGeometry {
    /// Box drawing. `weights` is up, right, down, left: 0 none, 1 light, 2 heavy, 3 double.
    static func lineRects(weights: [UInt8], cell: CGSize, scale: CGFloat) -> [CGRect] {
        let light = max(1, (cell.width / 8 * scale).rounded()) / scale
        let center = CGPoint(x: snap(cell.width / 2, scale), y: snap(cell.height / 2, scale))
        var rects: [CGRect] = []
        for (index, weight) in weights.enumerated() where weight > 0 {
            let thickness = weight == 2 ? light * 2 : light
            // Lines of a double stroke sit one thickness either side of the centre.
            let offsets: [CGFloat] = weight == 3 ? [-light, light] : [0]
            for offset in offsets {
                rects.append(segment(direction: index, offset: offset, thickness: thickness, center: center, cell: cell))
            }
        }
        return rects
    }

    /// One arm from the centre of the cell to its edge; it runs half a thickness past the centre so arms join.
    private static func segment(direction: Int, offset: CGFloat, thickness: CGFloat, center: CGPoint, cell: CGSize) -> CGRect {
        let half = thickness / 2
        switch direction {
        case 0: return CGRect(x: center.x + offset - half, y: 0, width: thickness, height: center.y + half)
        case 1: return CGRect(x: center.x - half, y: center.y + offset - half, width: cell.width - center.x + half, height: thickness)
        case 2: return CGRect(x: center.x + offset - half, y: center.y - half, width: thickness, height: cell.height - center.y + half)
        default: return CGRect(x: 0, y: center.y + offset - half, width: center.x + half, height: thickness)
        }
    }

    static func blockRects(_ rects: [TermRect], cell: CGSize, scale: CGFloat) -> [CGRect] {
        rects.map { rect in
            let x0 = snap(CGFloat(rect.x0) * cell.width, scale), x1 = snap(CGFloat(rect.x1) * cell.width, scale)
            let y0 = snap(CGFloat(rect.y0) * cell.height, scale), y1 = snap(CGFloat(rect.y1) * cell.height, scale)
            return CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0)
        }
    }

    /// The dots of a braille cell: two columns of four, bit n of `dots` is dot n + 1.
    static func brailleDots(_ dots: UInt8, cell: CGSize) -> [CGRect] {
        let positions: [(col: Int, row: Int)] = [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]
        let diameter = min(cell.width / 4, cell.height / 8)
        return positions.enumerated().compactMap { bit, position in
            guard dots & (1 << bit) != 0 else { return nil }
            let x = cell.width * (CGFloat(position.col) * 0.5 + 0.25) - diameter / 2
            let y = cell.height * (CGFloat(position.row) * 0.25 + 0.125) - diameter / 2
            return CGRect(x: x, y: y, width: diameter, height: diameter)
        }
    }

    private static func snap(_ value: CGFloat, _ scale: CGFloat) -> CGFloat {
        (value * scale).rounded() / scale
    }
}
