import CoreText
import KtrlrCore
import UIKit

/// Draws one terminal with Core Text and types into it. The Rust core owns the screen; this view keeps the rows of the
/// last frames and redraws only the rows a frame marks dirty, once per display tick. Gestures, selection and text input
/// live in the extensions beside this file.
final class TerminalView: UIView {
    /// Opens the terminal for the grid this view computed. Called once, from the first layout with a real size.
    typealias Open = @MainActor (_ cols: UInt16, _ rows: UInt16, _ palette: TermPalette, _ listener: TerminalListener) async throws -> Terminal

    struct Fit: Equatable {
        var cols: UInt16 = 0
        var rows: UInt16 = 0
        var cellWidth: UInt32 = 0
        var cellHeight: UInt32 = 0
    }

    let open: Open
    private(set) var palette: TermPalette
    var terminal: Terminal?
    var opening = false
    /// Whether the hub link is up. A terminal that lost its connection opens again when the link comes back.
    var hubLive = true {
        didSet { if hubLive && !oldValue { linkReturned() } }
    }
    /// The listener of the open in flight or of the open terminal. A callback from any other one is from a terminal this view let go of.
    private var events: TerminalEvents?
    private var reopenAttempts = 0
    private var reopenTask: Task<Void, Never>?
    private var openedAt: Date?
    /// Not open, and the link's return or a tap opens it again.
    private(set) var awaitsReopen = false
    var displayLink: CADisplayLink?
    var momentumLink: CADisplayLink?

    var metrics = TerminalMetrics(fontSize: TerminalFontSize.load(), scale: UITraitCollection.current.displayScale)
    let sprites = SpriteCache()
    var rows: [Int: [TermRun]] = [:]
    var grid = (cols: 0, rows: 0)
    var cursor: TermCursor?
    var selection: TermSelection?
    var scrollbar = TermScrollbar(total: 0, offset: 0, len: 0)
    var appScrolls = false
    var scrollCell = TermCell(col: 0, row: 0)
    var fitted = Fit()
    var fetching = false
    var wantsAnotherFrame = false

    var lineAccumulator = LineAccumulator()
    var momentum = ScrollMomentum(velocity: 0)
    var momentumStamp: CFTimeInterval = 0

    var composition = TerminalComposition()
    weak var inputDelegate: UITextInputDelegate?
    var markedTextStyle: [NSAttributedString.Key: Any]?
    lazy var tokenizer: UITextInputTokenizer = UITextInputStringTokenizer(textInput: self)

    var pressedCell = TermCell(col: 0, row: 0)
    var menuHasSelection = false
    var demoShown = false
    var editMenu: UIEditMenuInteraction?
    let startHandle = SelectionHandle(isStart: true)
    let endHandle = SelectionHandle(isStart: false)
    var handleGrab = CGSize.zero

    var pinchBase = TerminalMetrics.defaultSize
    var heldKeys: [UIKeyboardHIDUsage: Task<Void, Never>] = [:]

    var visibleLines: [String] = []
    var lineElements: [UIAccessibilityElement] = []
    var announcer = OutputAnnouncer()
    var announceTask: Task<Void, Never>?

    let message = UILabel()
    let jumpButton = UIButton(type: .system)
    let sizeLabel = UILabel()
    let compositionLabel = UILabel()
    lazy var accessory = KeyAccessoryBar { [weak self] key in self?.send(key) }
    /// The bar stays up with the software keyboard away: the view keeps first responder and swaps an empty input view for the keyboard.
    var keyboardShown = false
    var focusedOnce = false
    var onCompose: () -> Void = {}
    /// Hears where the last line with text ends.
    var onTextEnd: (CGFloat) -> Void = { _ in }

    init(open: @escaping Open, palette: TermPalette) {
        self.open = open
        self.palette = palette
        super.init(frame: .zero)
        backgroundColor = UIColor(rgb: palette.bg)
        startHandle.color = UIColor(rgb: palette.cursor)
        endHandle.color = UIColor(rgb: palette.cursor)
        contentMode = .redraw
        isOpaque = true
        isMultipleTouchEnabled = true
        accessory.onToggleKeyboard = { [weak self] in self?.setKeyboardShown(!(self?.keyboardShown ?? false)) }
        accessory.onCompose = { [weak self] in self?.onCompose() }
        configureAccessibility()
        configureSubviews()
        configureGestures()
        NotificationCenter.default.addObserver(self, selector: #selector(suspend), name: UIApplication.didEnterBackgroundNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(setNeedsLayout), name: UIApplication.willEnterForegroundNotification, object: nil)
    }

    required init?(coder: NSCoder) { fatalError("TerminalView is made in code") }

    private func configureSubviews() {
        message.textColor = UIColor(rgb: palette.fg).withAlphaComponent(0.7)
        message.font = .preferredFont(forTextStyle: .footnote)
        message.numberOfLines = 0
        message.textAlignment = .center
        addSubview(message)

        var jump = UIButton.Configuration.glass()
        jump.image = UIImage(systemName: "arrow.down.to.line")
        jump.title = nil
        jumpButton.configuration = jump
        jumpButton.accessibilityIdentifier = "jump-to-bottom"
        jumpButton.accessibilityLabel = "Jump to bottom"
        jumpButton.addAction(UIAction { [unowned self] _ in
            stopMomentum()
            terminal?.scrollToBottom()
        }, for: .touchUpInside)

        sizeLabel.font = .monospacedSystemFont(ofSize: 15, weight: .medium)
        sizeLabel.textColor = .white
        sizeLabel.backgroundColor = UIColor.black.withAlphaComponent(0.6)
        sizeLabel.textAlignment = .center
        sizeLabel.layer.cornerRadius = 8
        sizeLabel.clipsToBounds = true
        sizeLabel.alpha = 0
        sizeLabel.isUserInteractionEnabled = false
        sizeLabel.isAccessibilityElement = false
        addSubview(sizeLabel)

        compositionLabel.isUserInteractionEnabled = false
        compositionLabel.backgroundColor = UIColor(rgb: palette.selection)
        compositionLabel.accessibilityIdentifier = "composition"

        for handle in [startHandle, endHandle] {
            handle.addGestureRecognizer(UIPanGestureRecognizer(target: self, action: #selector(handleDragged)))
        }
    }

    // MARK: Lifecycle

    /// Closing detaches from the core, which gives the desktop its size back.
    func teardown() {
        displayLink?.invalidate()
        displayLink = nil
        stopMomentum()
        announceTask?.cancel()
        heldKeys.values.forEach { $0.cancel() }
        heldKeys = [:]
        reopenTask?.cancel()
        reopenTask = nil
        awaitsReopen = false
        events = nil
        terminal?.close()
        terminal = nil
    }

    /// In the background the terminal is closed, and a background task keeps the app running until the detach is sent; the next
    /// layout opens it again.
    @objc private func suspend() {
        var task = UIBackgroundTaskIdentifier.invalid
        task = UIApplication.shared.beginBackgroundTask { UIApplication.shared.endBackgroundTask(task) }
        defer { UIApplication.shared.endBackgroundTask(task) }
        teardown()
        opening = false
        reopenAttempts = 0
        fitted = Fit()
        show("Paused in the background.")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        message.frame = bounds.insetBy(dx: 24, dy: 0)
        jumpButton.frame = CGRect(x: bounds.maxX - 56, y: bounds.maxY - 56, width: 44, height: 44)
        sizeLabel.frame = CGRect(x: bounds.midX - 40, y: bounds.minY + 16, width: 80, height: 32)
        guard let scale = window?.screen.scale else { return }
        if metrics.scale != scale {
            metrics = TerminalMetrics(fontSize: metrics.fontSize, scale: scale)
            setNeedsDisplay()
        }
        let (cols, rows) = metrics.grid(in: bounds.size)
        let fit = Fit(cols: cols, rows: rows, cellWidth: UInt32((metrics.cellWidth * scale).rounded()), cellHeight: UInt32((metrics.cellHeight * scale).rounded()))
        guard bounds.width > 0, bounds.height > 0, fit != fitted else { return }
        fitted = fit
        if let terminal {
            sendSize(terminal)
        } else if !opening {
            opening = true
            show("Connecting...")
            Task { @MainActor in await self.openTerminal() }
        }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        setNeedsLayout()
        // The bar is part of the terminal, so it shows from the start; the keyboard waits for a tap or the keyboard button. First
        // responder is taken on the next turn, after the screen's push has put the view in the key window.
        if window != nil, !focusedOnce {
            focusedOnce = true
            DispatchQueue.main.async { [weak self] in self?.focusInput() }
        }
    }

    func focusInput() {
        accessory.setKeyboardShown(keyboardShown)
        if isFirstResponder { reloadInputViews() } else { becomeFirstResponder() }
    }

    func setKeyboardShown(_ shown: Bool) {
        keyboardShown = shown
        focusInput()
    }

    /// Writes a composed line without the key row's armed ctrl or alt, which belong to the next key the person presses.
    func sendComposed(_ text: String, enter: Bool) {
        guard let terminal else { return }
        stopMomentum()
        ComposeSend.run(ComposeSend.steps(for: text, enter: enter), on: terminal)
    }

    /// Takes the theme the bar's pills and keys are drawn in.
    func apply(theme: Theme) { accessory.apply(theme: theme) }

    @MainActor
    private func openTerminal() async {
        reopenTask?.cancel()
        reopenTask = nil
        let events = TerminalEvents(view: self)
        self.events = events
        do {
            let opened = palette
            let terminal = try await open(fitted.cols, fitted.rows, opened, events)
            // The view was torn down or sent to the background while this open was on its way.
            guard self.events === events else { return terminal.close() }
            self.terminal = terminal
            openedAt = Date()
            awaitsReopen = false
            if palette != opened { terminal.setPalette(palette: palette) }
            show(nil)
            sendSize(terminal)
            startDisplayLink()
        } catch {
            guard self.events === events else { return }
            self.events = nil
            notOpen(reason: nil, saying: "Could not open the terminal: \(error.plainText)")
        }
    }

    /// The terminal closed or did not open: the core says whether to try again now, later, or when the link is back.
    private func notOpen(reason: String?, saying message: String) {
        opening = false
        switch terminalReopen(reason: reason, attempts: UInt32(reopenAttempts), hubLive: hubLive) {
        case .never:
            awaitsReopen = false
            show(message)
        case .whenLinked:
            awaitsReopen = true
            show(hubLive ? "\(message)\nTap to try again." : "\(message)\nIt opens again when the hub is back.")
        case .after(let ms):
            awaitsReopen = true
            reopenAttempts += 1
            show("\(message)\nTrying again...")
            reopenTask = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(Int(ms)))
                guard !Task.isCancelled else { return }
                self?.reopen()
            }
        }
    }

    private func reopen() {
        guard terminal == nil, !opening, window != nil, fitted.cols > 0 else { return }
        opening = true
        Task { @MainActor in await self.openTerminal() }
    }

    private func linkReturned() {
        guard awaitsReopen else { return }
        reopenAttempts = 0
        reopen()
    }

    /// The person's tap on a terminal that is not open. False when there is nothing to try.
    func reopenByHand() -> Bool {
        guard awaitsReopen, terminal == nil, !opening else { return false }
        reopenAttempts = 0
        show("Connecting...")
        reopen()
        return true
    }

    private func sendSize(_ terminal: Terminal) {
        terminal.resize(cols: fitted.cols, rows: fitted.rows, cellW: fitted.cellWidth, cellH: fitted.cellHeight)
    }

    func show(_ text: String?) {
        message.text = text
        message.isHidden = text == nil
    }

    // MARK: Theme

    /// Recolours the open terminal in place; the next frame carries every row again.
    func apply(palette new: TermPalette) {
        guard new != palette else { return }
        palette = new
        terminal?.setPalette(palette: new)
        backgroundColor = UIColor(rgb: new.bg)
        message.textColor = UIColor(rgb: new.fg).withAlphaComponent(0.7)
        compositionLabel.backgroundColor = UIColor(rgb: new.selection)
        startHandle.color = UIColor(rgb: new.cursor)
        endHandle.color = UIColor(rgb: new.cursor)
        setNeedsDisplay()
    }

    // MARK: Font size

    /// Sets the font size and lets the next layout fit the grid to it, which resizes the terminal.
    func setFontSize(_ size: CGFloat) {
        let clamped = TerminalMetrics.clamp(size)
        guard clamped != metrics.fontSize else { return }
        metrics = TerminalMetrics(fontSize: clamped, scale: metrics.scale)
        TerminalFontSize.save(clamped)
        setNeedsDisplay()
        setNeedsLayout()
        showSizeLabel("\(Int(clamped)) pt")
    }

    private func showSizeLabel(_ text: String) {
        sizeLabel.text = text
        sizeLabel.layer.removeAllAnimations()
        sizeLabel.alpha = 1
        UIView.animate(withDuration: 0.4, delay: 0.8, options: [.beginFromCurrentState]) { self.sizeLabel.alpha = 0 }
    }

    // MARK: Frames

    private func startDisplayLink() {
        guard displayLink == nil else { return }
        let link = CADisplayLink(target: LinkTarget { [weak self] in self?.tick() }, selector: #selector(LinkTarget.fire))
        link.add(to: .main, forMode: .common)
        link.isPaused = false
        displayLink = link
    }

    func markDirty() {
        displayLink?.isPaused = false
    }

    /// A terminal that stayed open this long worked: its loss starts the tries over.
    private static let heldAfter: TimeInterval = 5

    fileprivate func closed(_ reason: String, from source: TerminalEvents) {
        guard source === events else { return }
        if let openedAt, Date().timeIntervalSince(openedAt) >= Self.heldAfter { reopenAttempts = 0 }
        displayLink?.invalidate()
        displayLink = nil
        stopMomentum()
        events = nil
        terminal?.close()
        terminal = nil
        notOpen(reason: reason, saying: reason == "lost" ? "The connection to the terminal was lost." : "The terminal ended (\(reason)).")
    }

    /// One frame at a time is fetched, off the main thread: the core answers after the output it already holds, and a burst
    /// of output must not stall the UI while it waits. Output that arrives meanwhile is picked up by the next tick.
    private func tick() {
        displayLink?.isPaused = true
        guard let terminal else { return }
        guard !fetching else {
            wantsAnotherFrame = true
            return
        }
        fetching = true
        Task { [weak self] in
            let frame = await Task.detached(priority: .userInitiated) { terminal.frame() }.value
            guard let self else { return }
            fetching = false
            if self.terminal === terminal { apply(frame) }
            if wantsAnotherFrame {
                wantsAnotherFrame = false
                displayLink?.isPaused = false
            }
        }
    }

    private func apply(_ frame: TermFrame) {
        guard frame.cols > 0 else { return }
        if (Int(frame.cols), Int(frame.rows)) != (grid.cols, grid.rows) {
            grid = (Int(frame.cols), Int(frame.rows))
            rows = rows.filter { $0.key < grid.rows }
            setNeedsDisplay()
        }
        backgroundColor = UIColor(rgb: frame.themeBg)
        for row in frame.dirty {
            rows[Int(row.index)] = row.runs
            invalidate(row: Int(row.index))
        }
        if !frame.dirty.isEmpty { screenChanged() }
        if let old = cursor { invalidate(row: Int(old.row)) }
        cursor = frame.cursor.visible ? frame.cursor : nil
        if let new = cursor { invalidate(row: Int(new.row)) }
        scrollbar = frame.scrollbar
        appScrolls = frame.appScrolls
        selection = frame.selection
        updateJumpButton()
        updateHandles()
        updateCompositionOverlay()
        demoCompositionIfAsked()
    }

    #if DEBUG
    /// The simulator cannot drive an input method, so a UI test shows the composition overlay by launching with
    /// KTRLR_POKE_IME_DEMO set to the text to compose.
    private func demoCompositionIfAsked() {
        guard !composition.isComposing, !demoShown, let text = ProcessInfo.processInfo.environment["KTRLR_POKE_IME_DEMO"] else { return }
        demoShown = true
        setMarkedText(text, selectedRange: NSRange(location: text.utf16.count, length: 0))
    }

    /// UIKit ends the composition about half a second after the terminal takes the keyboard, when the keyboard sets up its first input
    /// mode. The demo has no input method that would start it again, so it does that itself.
    func demoCompositionSurvivesUnmark() -> Bool {
        guard demoShown, composition.isComposing else { return false }
        composition.clear()
        demoShown = false
        DispatchQueue.main.async { self.demoCompositionIfAsked() }
        return true
    }
    #else
    private func demoCompositionIfAsked() {}
    #endif

    private func invalidate(row: Int) {
        setNeedsDisplay(CGRect(x: 0, y: CGFloat(row) * metrics.cellHeight, width: bounds.width, height: metrics.cellHeight))
    }

    /// A view that is not needed leaves the hierarchy rather than hiding in it: the accessibility tree of a text-input view lists
    /// hidden subviews too, so VoiceOver and the UI tests would still find them.
    func setPresent(_ view: UIView, _ present: Bool) {
        if present, view.superview == nil {
            addSubview(view)
        } else if !present, view.superview != nil {
            view.removeFromSuperview()
        }
    }

    var isScrolledUp: Bool { !appScrolls && scrollbar.offset + scrollbar.len < scrollbar.total }

    private func updateJumpButton() {
        setPresent(jumpButton, isScrolledUp)
    }

    // MARK: Drawing

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        context.setFillColor((backgroundColor ?? .black).cgColor)
        context.fill(rect)
        let first = max(0, Int(rect.minY / metrics.cellHeight))
        let last = min(grid.rows - 1, Int(rect.maxY / metrics.cellHeight))
        guard first <= last else { return }
        let glyphs = TerminalGlyphs(metrics: metrics, sprites: sprites)
        for row in first...last {
            draw(row: row, glyphs: glyphs, in: context)
        }
        if let cursor, Int(cursor.row) >= first, Int(cursor.row) <= last {
            drawCursor(cursor, in: context)
        }
    }

    private func draw(row: Int, glyphs: TerminalGlyphs, in context: CGContext) {
        let top = CGFloat(row) * metrics.cellHeight
        var col = 0
        for run in rows[row] ?? [] {
            let x = CGFloat(col) * metrics.cellWidth
            if let bg = run.bg {
                context.setFillColor(UIColor(rgb: bg).cgColor)
                context.fill(CGRect(x: x, y: top, width: CGFloat(run.cols) * metrics.cellWidth, height: metrics.cellHeight))
            }
            glyphs.draw(run, x: x, top: top, in: context)
            col += Int(run.cols)
        }
    }

    private func drawCursor(_ cursor: TermCursor, in context: CGContext) {
        let cell = cellRect(col: Int(cursor.col), row: Int(cursor.row))
        let color = UIColor(rgb: cursor.color)
        let stroke = max(2, 1 / metrics.scale)
        switch cursor.shape {
        case .block:
            context.setFillColor(color.withAlphaComponent(0.6).cgColor)
            context.fill(cell)
        case .bar:
            context.setFillColor(color.cgColor)
            context.fill(CGRect(x: cell.minX, y: cell.minY, width: stroke, height: cell.height))
        case .underline:
            context.setFillColor(color.cgColor)
            context.fill(CGRect(x: cell.minX, y: cell.maxY - stroke, width: cell.width, height: stroke))
        case .hollow:
            context.setStrokeColor(color.cgColor)
            context.setLineWidth(1)
            context.stroke(cell.insetBy(dx: 0.5, dy: 0.5))
        }
    }

    func cellRect(col: Int, row: Int) -> CGRect {
        CGRect(x: CGFloat(col) * metrics.cellWidth, y: CGFloat(row) * metrics.cellHeight, width: metrics.cellWidth, height: metrics.cellHeight)
    }

    // MARK: Keys

    /// Sends a key, with the sticky ctrl of the key row applied once.
    func send(_ key: TermKey) {
        var key = key
        let armed = accessory.takeModifiers()
        if armed.ctrl { key.ctrl = true }
        if armed.alt { key.alt = true }
        stopMomentum()
        terminal?.key(key: key)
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
        DispatchQueue.main.async { self.view?.closed(reason, from: self) }
    }
}

/// CADisplayLink retains its target; this keeps the view from being retained by it.
final class LinkTarget: NSObject {
    private let action: @MainActor () -> Void

    init(_ action: @escaping @MainActor () -> Void) { self.action = action }

    @MainActor @objc func fire() { action() }
}

extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(red: CGFloat((rgb >> 16) & 0xff) / 255, green: CGFloat((rgb >> 8) & 0xff) / 255, blue: CGFloat(rgb & 0xff) / 255, alpha: 1)
    }
}
