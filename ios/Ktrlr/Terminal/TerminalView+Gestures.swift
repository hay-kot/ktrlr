import KtrlrCore
import UIKit

extension TerminalView: UIGestureRecognizerDelegate, @preconcurrency UIEditMenuInteractionDelegate {
    func configureGestures() {
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned))
        pan.maximumNumberOfTouches = 1
        let press = UILongPressGestureRecognizer(target: self, action: #selector(longPressed))
        press.minimumPressDuration = 0.35
        let recognizers = [UITapGestureRecognizer(target: self, action: #selector(tapped)), pan, press, UIPinchGestureRecognizer(target: self, action: #selector(pinched))]
        for recognizer in recognizers {
            recognizer.delegate = self
            addGestureRecognizer(recognizer)
        }
        let menu = UIEditMenuInteraction(delegate: self)
        addInteraction(menu)
        editMenu = menu
    }

    // MARK: Scrolling

    @objc private func panned(_ pan: UIPanGestureRecognizer) {
        switch pan.state {
        case .began:
            stopMomentum()
            lineAccumulator.reset()
        case .changed:
            scrollCell = cell(at: pan.location(in: self))
            scroll(byPoints: pan.translation(in: self).y)
            pan.setTranslation(.zero, in: self)
        case .ended:
            startMomentum(velocity: pan.velocity(in: self).y)
        default:
            break
        }
    }

    /// Dragging down pulls older output into view.
    private func scroll(byPoints points: CGFloat) {
        let lines = lineAccumulator.lines(adding: points, lineHeight: metrics.cellHeight)
        if lines != 0 { terminal?.scroll(rows: Int32(clamping: lines), at: scrollCell) }
    }

    private func startMomentum(velocity: CGFloat) {
        momentum = ScrollMomentum(velocity: velocity)
        guard momentum.isMoving else { return }
        momentumStamp = CACurrentMediaTime()
        let link = CADisplayLink(target: LinkTarget { [weak self] in self?.momentumTick() }, selector: #selector(LinkTarget.fire))
        link.add(to: .main, forMode: .common)
        momentumLink = link
    }

    private func momentumTick() {
        let now = CACurrentMediaTime()
        let points = momentum.advance(seconds: now - momentumStamp)
        momentumStamp = now
        scroll(byPoints: points)
        let atTop = scrollbar.offset == 0 && momentum.velocity > 0
        let atBottom = !isScrolledUp && momentum.velocity < 0
        if !momentum.isMoving || ScrollMomentum.reachedEnd(appScrolls: appScrolls, atTop: atTop, atBottom: atBottom) { stopMomentum() }
    }

    func stopMomentum() {
        momentum.stop()
        momentumLink?.invalidate()
        momentumLink = nil
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        stopMomentum()
        super.touchesBegan(touches, with: event)
    }

    // MARK: Font size

    @objc private func pinched(_ pinch: UIPinchGestureRecognizer) {
        if pinch.state == .began { pinchBase = metrics.fontSize }
        guard pinch.state == .began || pinch.state == .changed else { return }
        setFontSize(pinchBase * pinch.scale)
    }

    // MARK: Selection

    @objc func tapped() {
        if reopenByHand() { return }
        if selection != nil { terminal?.clearSelection() }
        setKeyboardShown(true)
    }

    func cell(at point: CGPoint) -> TermCell {
        let cell = metrics.cell(at: point, cols: grid.cols, rows: grid.rows)
        return TermCell(col: UInt16(cell.col), row: UInt16(cell.row))
    }

    @objc private func longPressed(_ press: UILongPressGestureRecognizer) {
        let cell = cell(at: press.location(in: self))
        switch press.state {
        case .began:
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            pressedCell = cell
            terminal?.selectWord(at: cell)
        case .changed:
            if cell.col != pressedCell.col || cell.row != pressedCell.row {
                terminal?.select(from: pressedCell, to: cell)
            }
        case .ended:
            presentEditMenu(near: press.location(in: self))
        default:
            break
        }
    }

    @objc func handleDragged(_ pan: UIPanGestureRecognizer) {
        guard let handle = pan.view as? SelectionHandle, let selection else { return }
        let anchor = handle.isStart ? endCell(of: selection) : startCell(of: selection)
        let point = pan.location(in: self)
        if pan.state == .began {
            handleGrab = CGSize(width: handle.edge.x - point.x, height: handle.edge.y - point.y)
        }
        switch pan.state {
        case .began, .changed:
            editMenu?.dismissMenu()
            let edge = CGPoint(x: point.x + handleGrab.width, y: point.y + handleGrab.height)
            // The handle sits on a cell's corner; the cell it points at is the one inside that corner.
            let inside = CGPoint(x: edge.x + (handle.isStart ? 1 : -1) * metrics.cellWidth / 2, y: edge.y + (handle.isStart ? 1 : -1) * metrics.cellHeight / 2)
            terminal?.select(from: anchor, to: cell(at: inside))
        case .ended, .cancelled:
            presentEditMenu(near: point)
        default:
            break
        }
    }

    private func startCell(of selection: TermSelection) -> TermCell {
        clampedCell(col: selection.startCol, row: selection.startRow)
    }

    private func endCell(of selection: TermSelection) -> TermCell {
        clampedCell(col: selection.endCol, row: selection.endRow)
    }

    private func clampedCell(col: UInt16, row: Int64) -> TermCell {
        TermCell(col: col, row: UInt16(min(max(0, row), Int64(max(0, grid.rows - 1)))))
    }

    func updateHandles() {
        guard let selection, terminal != nil else {
            setPresent(startHandle, false)
            setPresent(endHandle, false)
            return
        }
        let rows = Int64(grid.rows)
        let startVisible = (0..<rows).contains(selection.startRow)
        let endVisible = (0..<rows).contains(selection.endRow)
        setPresent(startHandle, startVisible)
        setPresent(endHandle, endVisible)
        if startVisible {
            startHandle.place(at: CGPoint(x: CGFloat(selection.startCol) * metrics.cellWidth, y: CGFloat(selection.startRow) * metrics.cellHeight), cellHeight: metrics.cellHeight)
        }
        if endVisible {
            endHandle.place(at: CGPoint(x: CGFloat(Int(selection.endCol) + 1) * metrics.cellWidth, y: CGFloat(selection.endRow + 1) * metrics.cellHeight), cellHeight: metrics.cellHeight)
        }
    }

    // MARK: Edit menu

    /// Shows Copy (when text is selected) and Paste. The core answers the selection question after it has handled the
    /// selection events before it, so the menu never shows for a selection that is not made yet.
    func presentEditMenu(near fallback: CGPoint) {
        guard let terminal else { return }
        Task { [weak self] in
            let text = await Task.detached(priority: .userInitiated) { terminal.selectionText() }.value
            guard let self, self.terminal === terminal else { return }
            menuHasSelection = text != nil
            var point = fallback
            if menuHasSelection, let selection {
                let row = min(max(0, selection.startRow), Int64(max(0, grid.rows - 1)))
                let middle = (CGFloat(selection.startCol) + CGFloat(selection.endCol) / 2) * metrics.cellWidth
                point = CGPoint(x: middle, y: CGFloat(row) * metrics.cellHeight)
            }
            point.x = min(max(point.x, 60), max(60, bounds.width - 60))
            let configuration = UIEditMenuConfiguration(identifier: nil, sourcePoint: point)
            configuration.preferredArrowDirection = .down
            editMenu?.presentEditMenu(with: configuration)
        }
    }

    func editMenuInteraction(_ interaction: UIEditMenuInteraction, menuFor configuration: UIEditMenuConfiguration, suggestedActions: [UIMenuElement]) -> UIMenu? {
        var actions: [UIMenuElement] = []
        if menuHasSelection {
            actions.append(UIAction(title: "Copy", image: UIImage(systemName: "doc.on.doc")) { [weak self] _ in self?.copySelection() })
        }
        if UIPasteboard.general.hasStrings {
            actions.append(UIAction(title: "Paste", image: UIImage(systemName: "doc.on.clipboard")) { [weak self] _ in self?.pasteFromPasteboard() })
        }
        return UIMenu(children: actions)
    }

    func copySelection() {
        guard let text = terminal?.selectionText() else { return }
        UIPasteboard.general.string = text
        terminal?.clearSelection()
    }

    func pasteFromPasteboard() {
        guard let text = UIPasteboard.general.string, !text.isEmpty else { return }
        stopMomentum()
        terminal?.paste(text: text)
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        switch action {
        case #selector(copy(_:)): selection != nil
        case #selector(paste(_:)): UIPasteboard.general.hasStrings
        default: false
        }
    }

    override func copy(_ sender: Any?) { copySelection() }
    override func paste(_ sender: Any?) { pasteFromPasteboard() }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        // A touch on a selection handle belongs to the handle's own drag, not to scrolling or a new selection.
        !(touch.view is SelectionHandle) || gestureRecognizer.view is SelectionHandle
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldRequireFailureOf other: UIGestureRecognizer) -> Bool {
        // A drag from the screen's edge is the swipe back. The terminal's scrolling would take it first.
        gestureRecognizer is UIPanGestureRecognizer && other is UIScreenEdgePanGestureRecognizer
    }
}

/// A selection's end marker: a stem along the cell edge with a knob, 44 points wide so a finger can take it.
final class SelectionHandle: UIView {
    let isStart: Bool
    private(set) var edge = CGPoint.zero
    var color = UIColor.label {
        didSet { setNeedsDisplay() }
    }
    private static let knob: CGFloat = 12

    init(isStart: Bool) {
        self.isStart = isStart
        super.init(frame: .zero)
        backgroundColor = .clear
        isOpaque = false
        accessibilityIdentifier = isStart ? "selection-handle-start" : "selection-handle-end"
        accessibilityLabel = isStart ? "Selection start" : "Selection end"
        isAccessibilityElement = true
    }

    required init?(coder: NSCoder) { fatalError("SelectionHandle is made in code") }

    /// `edge` is the corner of the cell the handle marks: top left of the first cell, bottom right of the last.
    func place(at edge: CGPoint, cellHeight: CGFloat) {
        self.edge = edge
        let height = cellHeight + Self.knob * 2
        frame = CGRect(x: edge.x - 22, y: isStart ? edge.y - Self.knob * 2 : edge.y - cellHeight, width: 44, height: height)
        setNeedsDisplay()
    }

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        context.setFillColor(color.cgColor)
        let cellHeight = bounds.height - Self.knob * 2
        let stemTop = isStart ? Self.knob * 2 - Self.knob : 0
        context.fill(CGRect(x: 21, y: stemTop, width: 2, height: cellHeight + Self.knob))
        let knobY = isStart ? Self.knob : bounds.height - Self.knob
        context.fillEllipse(in: CGRect(x: 22 - Self.knob / 2, y: knobY - Self.knob / 2, width: Self.knob, height: Self.knob))
    }
}
