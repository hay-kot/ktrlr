import CoreText
import KtrlrCore
import UIKit

/// Draws one terminal with Core Text and types into it. The Rust core owns the screen; this view keeps the rows of the
/// last frames and redraws only the rows a frame marks dirty, once per display tick.
final class TerminalView: UIView, UIKeyInput {
    /// Opens the terminal for the grid this view computed. Called once, from the first layout with a real size.
    typealias Open = @MainActor (_ cols: UInt16, _ rows: UInt16, _ listener: TerminalListener) async throws -> Terminal

    private let open: Open
    private var terminal: Terminal?
    private var opening = false
    private var displayLink: CADisplayLink?

    private let fonts = TerminalFonts()
    private var rows: [Int: [TermRun]] = [:]
    private var grid = (cols: 0, rows: 0)
    private var cursor: TermCursor?
    private var fitted = (cols: UInt16(0), rows: UInt16(0))
    private var scrollRemainder: CGFloat = 0
    /// The grid may be another viewer's, wider than the phone: it draws scaled and pans sideways.
    private var zoom: CGFloat = 1
    private var userZoomed = false
    private var offsetX: CGFloat = 0
    private let control: TerminalControl
    private let message = UILabel()
    private lazy var accessory = KeyAccessoryBar { [weak self] key in self?.send(key) }

    init(control: TerminalControl, open: @escaping Open) {
        self.control = control
        self.open = open
        super.init(frame: .zero)
        backgroundColor = UIColor(rgb: 0x111318)
        contentMode = .redraw
        isOpaque = true
        message.textColor = .secondaryLabel
        message.font = .preferredFont(forTextStyle: .footnote)
        message.numberOfLines = 0
        message.textAlignment = .center
        addSubview(message)
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        addGestureRecognizer(UIPanGestureRecognizer(target: self, action: #selector(panned)))
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched)))
        NotificationCenter.default.addObserver(self, selector: #selector(suspend), name: UIApplication.didEnterBackgroundNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(setNeedsLayout), name: UIApplication.willEnterForegroundNotification, object: nil)
        control.view = self
    }

    required init?(coder: NSCoder) { fatalError("TerminalView is made in code") }

    // MARK: Lifecycle

    /// Closing detaches from the core, which hands the size back to the other viewers.
    func teardown() {
        displayLink?.invalidate()
        displayLink = nil
        terminal?.close()
        terminal = nil
    }

    /// In the background the terminal is closed; the next layout opens it again.
    @objc private func suspend() {
        teardown()
        opening = false
        fitted = (0, 0)
        show("Paused in the background.")
    }

    func fit() {
        userZoomed = false
        terminal?.fit()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        message.frame = bounds.insetBy(dx: 24, dy: 0)
        let cols = UInt16(clamping: max(2, Int(bounds.width / fonts.cellWidth)))
        let rows = UInt16(clamping: max(1, Int(bounds.height / fonts.cellHeight)))
        guard bounds.width > 0, bounds.height > 0, (cols, rows) != (fitted.cols, fitted.rows) else { return }
        fitted = (cols, rows)
        if let terminal {
            sendSize(terminal)
        } else if !opening {
            opening = true
            show("Connecting...")
            Task { @MainActor in await self.openTerminal() }
        }
    }

    @MainActor
    private func openTerminal() async {
        do {
            let terminal = try await open(fitted.cols, fitted.rows, TerminalEvents(view: self))
            self.terminal = terminal
            show(nil)
            sendSize(terminal)
            startDisplayLink()
        } catch {
            opening = false
            show("Could not open the terminal: \(error.localizedDescription)")
        }
    }

    private func sendSize(_ terminal: Terminal) {
        let scale = window?.screen.scale ?? traitCollection.displayScale
        terminal.resize(cols: fitted.cols, rows: fitted.rows, cellW: UInt32((fonts.cellWidth * scale).rounded()), cellH: UInt32((fonts.cellHeight * scale).rounded()))
    }

    private func show(_ text: String?) {
        message.text = text
        message.isHidden = text == nil
    }

    // MARK: Frames

    private func startDisplayLink() {
        guard displayLink == nil else { return }
        let link = CADisplayLink(target: DisplayTick(self), selector: #selector(DisplayTick.tick))
        link.add(to: .main, forMode: .common)
        link.isPaused = false
        displayLink = link
    }

    fileprivate func markDirty() {
        displayLink?.isPaused = false
    }

    fileprivate func closed(_ reason: String) {
        show("The terminal ended (\(reason)).")
    }

    fileprivate func tick() {
        displayLink?.isPaused = true
        guard let terminal else { return }
        apply(terminal.frame())
    }

    private var contentWidth: CGFloat { CGFloat(grid.cols) * fonts.cellWidth * zoom }

    private func clampOffset() {
        offsetX = min(0, max(offsetX, bounds.width - contentWidth))
    }

    private var scaled: Bool { zoom != 1 || offsetX != 0 }

    private func apply(_ frame: TermFrame) {
        if (Int(frame.cols), Int(frame.rows)) != (grid.cols, grid.rows) {
            grid = (Int(frame.cols), Int(frame.rows))
            rows = rows.filter { $0.key < grid.rows }
            if !userZoomed, grid.cols > 0 { zoom = min(1, bounds.width / (CGFloat(grid.cols) * fonts.cellWidth)) }
            clampOffset()
            setNeedsDisplay()
        }
        if control.leads != frame.leads { control.leads = frame.leads }
        backgroundColor = UIColor(rgb: frame.themeBg)
        for row in frame.dirty {
            rows[Int(row.index)] = row.runs
            invalidate(row: Int(row.index))
        }
        if let old = cursor { invalidate(row: Int(old.row)) }
        cursor = frame.cursor.visible ? frame.cursor : nil
        if let new = cursor { invalidate(row: Int(new.row)) }
    }

    private func invalidate(row: Int) {
        if scaled {
            setNeedsDisplay()
        } else {
            setNeedsDisplay(CGRect(x: 0, y: CGFloat(row) * fonts.cellHeight, width: bounds.width, height: fonts.cellHeight))
        }
    }

    // MARK: Drawing

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        context.setFillColor((backgroundColor ?? .black).cgColor)
        context.fill(rect)
        let rowHeight = fonts.cellHeight * zoom
        let first = max(0, Int(rect.minY / rowHeight))
        let last = min(grid.rows - 1, Int(rect.maxY / rowHeight))
        guard first <= last else { return }
        context.translateBy(x: offsetX, y: 0)
        context.scaleBy(x: zoom, y: zoom)
        for row in first...last {
            draw(row: row, in: context)
        }
        if let cursor, Int(cursor.row) >= first, Int(cursor.row) <= last {
            drawCursor(cursor, in: context)
        }
    }

    private func draw(row: Int, in context: CGContext) {
        let top = CGFloat(row) * fonts.cellHeight
        var col = 0
        for run in rows[row] ?? [] {
            let x = CGFloat(col) * fonts.cellWidth
            let width = CGFloat(run.cols) * fonts.cellWidth
            if let bg = run.bg {
                context.setFillColor(UIColor(rgb: bg).cgColor)
                context.fill(CGRect(x: x, y: top, width: width, height: fonts.cellHeight))
            }
            drawText(run, x: x, top: top, in: context)
            col += Int(run.cols)
        }
    }

    private func drawText(_ run: TermRun, x: CGFloat, top: CGFloat, in context: CGContext) {
        let color = UIColor(rgb: run.fg).cgColor
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): fonts.font(bold: run.bold, italic: run.italic),
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): color,
        ]
        context.saveGState()
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        let baseline = top + fonts.ascent
        if run.text.allSatisfy(\.isASCII) {
            context.textPosition = CGPoint(x: x, y: baseline)
            CTLineDraw(CTLineCreateWithAttributedString(NSAttributedString(string: run.text, attributes: attributes)), context)
        } else {
            // Glyphs outside the monospaced font come from other fonts with other advances, so each one sits on its own cell.
            var cellX = x
            for character in run.text {
                let line = CTLineCreateWithAttributedString(NSAttributedString(string: String(character), attributes: attributes))
                context.textPosition = CGPoint(x: cellX, y: baseline)
                CTLineDraw(line, context)
                let cells = max(1, (CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil)) / fonts.cellWidth).rounded())
                cellX += cells * fonts.cellWidth
            }
        }
        context.restoreGState()
        if run.underline != 0 || run.strike {
            context.setStrokeColor(color)
            context.setLineWidth(1)
            let width = CGFloat(run.cols) * fonts.cellWidth
            if run.underline != 0 {
                let y = top + fonts.cellHeight - 1.5
                context.move(to: CGPoint(x: x, y: y))
                context.addLine(to: CGPoint(x: x + width, y: y))
            }
            if run.strike {
                let y = top + fonts.cellHeight / 2
                context.move(to: CGPoint(x: x, y: y))
                context.addLine(to: CGPoint(x: x + width, y: y))
            }
            context.strokePath()
        }
    }

    private func drawCursor(_ cursor: TermCursor, in context: CGContext) {
        let cell = CGRect(x: CGFloat(cursor.col) * fonts.cellWidth, y: CGFloat(cursor.row) * fonts.cellHeight, width: fonts.cellWidth, height: fonts.cellHeight)
        context.setFillColor(UIColor(rgb: cursor.color).withAlphaComponent(0.6).cgColor)
        context.fill(cell)
    }

    // MARK: Input

    override var canBecomeFirstResponder: Bool { true }
    override var inputAccessoryView: UIView? { accessory }

    var hasText: Bool { true }
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    var keyboardType: UIKeyboardType = .asciiCapable

    func insertText(_ text: String) {
        if text == "\n" {
            send(TermKey(key: .enter, ctrl: false, alt: false, shift: false))
        } else if accessory.ctrlArmed, text.count == 1 {
            send(TermKey(key: .character(text: text.lowercased()), ctrl: false, alt: false, shift: false))
        } else {
            terminal?.text(text: text)
        }
    }

    func deleteBackward() {
        send(TermKey(key: .backspace, ctrl: false, alt: false, shift: false))
    }

    /// Sends a key, with the sticky ctrl of the key row applied once.
    private func send(_ key: TermKey) {
        var key = key
        if accessory.takeCtrl() { key.ctrl = true }
        terminal?.key(key: key)
    }

    @objc private func tapped() {
        becomeFirstResponder()
    }

    @objc private func panned(_ pan: UIPanGestureRecognizer) {
        let drag = pan.translation(in: self)
        pan.setTranslation(.zero, in: self)
        if drag.x != 0, contentWidth > bounds.width {
            offsetX += drag.x
            clampOffset()
            setNeedsDisplay()
        }
        scrollRemainder += drag.y
        let rowHeight = fonts.cellHeight * zoom
        let lines = Int32((scrollRemainder / rowHeight).rounded(.towardZero))
        guard lines != 0 else { return }
        scrollRemainder -= CGFloat(lines) * rowHeight
        // Dragging down pulls older output into view.
        terminal?.scroll(rows: lines)
    }

    @objc private func pinched(_ pinch: UIPinchGestureRecognizer) {
        zoom = min(2, max(0.3, zoom * pinch.scale))
        pinch.scale = 1
        userZoomed = true
        clampOffset()
        setNeedsDisplay()
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var unhandled = Set<UIPress>()
        for press in presses {
            if let key = press.key, let termKey = Self.termKey(for: key) {
                send(termKey)
            } else {
                unhandled.insert(press)
            }
        }
        if !unhandled.isEmpty { super.pressesBegan(unhandled, with: event) }
    }

    private static func termKey(for key: UIKey) -> TermKey? {
        let shift = key.modifierFlags.contains(.shift)
        let ctrl = key.modifierFlags.contains(.control)
        let alt = key.modifierFlags.contains(.alternate)
        let named: TermKeyCode? = switch key.keyCode {
        case .keyboardUpArrow: .up
        case .keyboardDownArrow: .down
        case .keyboardLeftArrow: .left
        case .keyboardRightArrow: .right
        case .keyboardEscape: .escape
        case .keyboardTab: .tab
        case .keyboardReturnOrEnter: .enter
        case .keyboardDeleteOrBackspace: .backspace
        case .keyboardDeleteForward: .delete
        case .keyboardHome: .home
        case .keyboardEnd: .end
        case .keyboardPageUp: .pageUp
        case .keyboardPageDown: .pageDown
        default: nil
        }
        if let named { return TermKey(key: named, ctrl: ctrl, alt: alt, shift: shift) }
        // Plain characters reach insertText; only chords with ctrl or alt need the key encoder.
        guard ctrl || alt, !key.charactersIgnoringModifiers.isEmpty else { return nil }
        return TermKey(key: .character(text: key.charactersIgnoringModifiers), ctrl: ctrl, alt: alt, shift: shift)
    }
}

/// The Rust actor calls these on its own thread.
private final class TerminalEvents: TerminalListener, @unchecked Sendable {
    private weak var view: TerminalView?

    init(view: TerminalView) { self.view = view }

    func onDirty() {
        DispatchQueue.main.async { self.view?.markDirty() }
    }

    func onClosed(reason: String) {
        DispatchQueue.main.async { self.view?.closed(reason) }
    }
}

/// CADisplayLink retains its target; this keeps the view from being retained by it.
@MainActor
private final class DisplayTick: NSObject {
    private weak var view: TerminalView?

    init(_ view: TerminalView) { self.view = view }

    @objc func tick() { view?.tick() }
}

/// The monospaced font and the cell it makes.
private struct TerminalFonts {
    let size: CGFloat = 13
    let regular: UIFont
    let cellWidth: CGFloat
    let cellHeight: CGFloat
    let ascent: CGFloat

    init() {
        regular = UIFont(name: "Menlo-Regular", size: size) ?? .monospacedSystemFont(ofSize: size, weight: .regular)
        let ct = regular as CTFont
        var glyph = CTFontGetGlyphWithName(ct, "M" as CFString)
        var advance = CGSize.zero
        CTFontGetAdvancesForGlyphs(ct, .horizontal, &glyph, &advance, 1)
        cellWidth = advance.width
        ascent = CTFontGetAscent(ct)
        cellHeight = (CTFontGetAscent(ct) + CTFontGetDescent(ct) + CTFontGetLeading(ct)).rounded(.up)
    }

    func font(bold: Bool, italic: Bool) -> CTFont {
        var traits: UIFontDescriptor.SymbolicTraits = []
        if bold { traits.insert(.traitBold) }
        if italic { traits.insert(.traitItalic) }
        guard !traits.isEmpty, let descriptor = regular.fontDescriptor.withSymbolicTraits(traits) else { return regular as CTFont }
        return UIFont(descriptor: descriptor, size: size) as CTFont
    }
}

extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(red: CGFloat((rgb >> 16) & 0xff) / 255, green: CGFloat((rgb >> 8) & 0xff) / 255, blue: CGFloat(rgb & 0xff) / 255, alpha: 1)
    }
}
