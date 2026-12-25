import KtrlrCore
import UIKit

/// Typing: the keyboard's text, an input method's marked text (UITextInput), and hardware keys.
extension TerminalView: UITextInput {
    // MARK: Traits

    // The keyboard must hand over exactly what was typed: autocorrection, smart punctuation and predictions would rewrite
    // commands as they are typed, and the default keyboard type keeps the Japanese and Chinese keyboards available.
    var autocorrectionType: UITextAutocorrectionType { get { .no } set {} }
    var autocapitalizationType: UITextAutocapitalizationType { get { .none } set {} }
    var spellCheckingType: UITextSpellCheckingType { get { .no } set {} }
    var smartQuotesType: UITextSmartQuotesType { get { .no } set {} }
    var smartDashesType: UITextSmartDashesType { get { .no } set {} }
    var smartInsertDeleteType: UITextSmartInsertDeleteType { get { .no } set {} }
    var inlinePredictionType: UITextInlinePredictionType { get { .no } set {} }
    var writingToolsBehavior: UIWritingToolsBehavior { get { .none } set {} }
    var keyboardType: UIKeyboardType { get { .default } set {} }
    var enablesReturnKeyAutomatically: Bool { get { false } set {} }

    override var canBecomeFirstResponder: Bool { true }
    override var inputAccessoryView: UIView? { accessory }
    override var inputView: UIView? { keyboardShown ? nil : Self.noKeyboard }

    /// A zero-size input view: the system shows no keyboard for it, and the accessory bar still sits at the bottom.
    private static let noKeyboard = UIView(frame: .zero)

    // MARK: UIKeyInput

    var hasText: Bool { true }

    func insertText(_ text: String) {
        // Typing replaces what the input method was composing.
        composition.clear()
        updateCompositionOverlay()
        if text == "\n" {
            send(TermKey(key: .enter, ctrl: false, alt: false, shift: false))
        } else if accessory.ctrlArmed || accessory.altArmed, text.count == 1 {
            send(TermKey(key: .character(text: text.lowercased()), ctrl: false, alt: false, shift: false))
        } else {
            stopMomentum()
            terminal?.text(text: text)
        }
    }

    func deleteBackward() {
        if composition.deleteBackward() {
            updateCompositionOverlay()
        } else {
            send(TermKey(key: .backspace, ctrl: false, alt: false, shift: false))
        }
    }

    // MARK: Marked text

    var textInputView: UIView { self }

    func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
        composition.setMarked(markedText, selected: selectedRange)
        updateCompositionOverlay()
    }

    func unmarkText() {
        #if DEBUG
        if demoCompositionSurvivesUnmark() { return }
        #endif
        if let text = composition.commit() {
            stopMomentum()
            terminal?.text(text: text)
        }
        updateCompositionOverlay()
    }

    var markedTextRange: UITextRange? {
        composition.isComposing ? TermTextRange(0, composition.length) : nil
    }

    var selectedTextRange: UITextRange? {
        get { TermTextRange(composition.caret, composition.caret) }
        set { if let range = newValue as? TermTextRange { composition.moveCaret(to: range.to.offset) } }
    }

    var beginningOfDocument: UITextPosition { TermTextPosition(0) }
    var endOfDocument: UITextPosition { TermTextPosition(composition.length) }

    func text(in range: UITextRange) -> String? {
        guard let range = range as? TermTextRange else { return nil }
        return composition.text(from: range.from.offset, to: range.to.offset)
    }

    func replace(_ range: UITextRange, withText text: String) {
        insertText(text)
    }

    func textRange(from fromPosition: UITextPosition, to toPosition: UITextPosition) -> UITextRange? {
        guard let from = fromPosition as? TermTextPosition, let to = toPosition as? TermTextPosition else { return nil }
        return TermTextRange(from.offset, to.offset)
    }

    func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
        guard let position = position as? TermTextPosition else { return nil }
        let moved = position.offset + offset
        return (0...composition.length).contains(moved) ? TermTextPosition(moved) : nil
    }

    func position(from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int) -> UITextPosition? {
        switch direction {
        case .left, .up: self.position(from: position, offset: -offset)
        default: self.position(from: position, offset: offset)
        }
    }

    func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
        guard let a = position as? TermTextPosition, let b = other as? TermTextPosition else { return .orderedSame }
        return a.offset < b.offset ? .orderedAscending : a.offset > b.offset ? .orderedDescending : .orderedSame
    }

    func offset(from: UITextPosition, to: UITextPosition) -> Int {
        ((to as? TermTextPosition)?.offset ?? 0) - ((from as? TermTextPosition)?.offset ?? 0)
    }

    func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
        switch direction {
        case .left, .up: range.start
        default: range.end
        }
    }

    func characterRange(byExtending position: UITextPosition, in direction: UITextLayoutDirection) -> UITextRange? {
        textRange(from: position, to: position)
    }

    func baseWritingDirection(for position: UITextPosition, in direction: UITextStorageDirection) -> NSWritingDirection { .leftToRight }
    func setBaseWritingDirection(_ writingDirection: NSWritingDirection, for range: UITextRange) {}

    /// The input method places its candidate list by these: both are the terminal's cursor cell.
    func firstRect(for range: UITextRange) -> CGRect { cursorRect() }
    func caretRect(for position: UITextPosition) -> CGRect { cursorRect() }
    func selectionRects(for range: UITextRange) -> [UITextSelectionRect] { [] }
    func closestPosition(to point: CGPoint) -> UITextPosition? { endOfDocument }
    func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? { range.end }
    func characterRange(at point: CGPoint) -> UITextRange? { nil }

    private func cursorRect() -> CGRect {
        guard let cursor else { return CGRect(x: 0, y: bounds.maxY - metrics.cellHeight, width: metrics.cellWidth, height: metrics.cellHeight) }
        return cellRect(col: Int(cursor.col), row: Int(cursor.row))
    }

    /// The marked text shows over the cursor, underlined, until the input method commits it.
    func updateCompositionOverlay() {
        setPresent(compositionLabel, composition.isComposing)
        guard composition.isComposing else { return }
        compositionLabel.attributedText = NSAttributedString(string: composition.marked, attributes: [
            .font: metrics.regular,
            .foregroundColor: UIColor(rgb: palette.fg),
            .underlineStyle: NSUnderlineStyle.single.rawValue,
        ])
        compositionLabel.sizeToFit()
        let cell = cursorRect()
        var size = compositionLabel.bounds.size
        size.height = metrics.cellHeight
        let x = min(cell.minX, max(0, bounds.width - size.width))
        compositionLabel.frame = CGRect(origin: CGPoint(x: x, y: cell.minY), size: size)
    }

    // MARK: Hardware keys

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var unhandled = Set<UIPress>()
        for press in presses {
            guard let key = press.key else {
                unhandled.insert(press)
                continue
            }
            switch HardwareKeys.action(keyCode: key.keyCode, charactersIgnoringModifiers: key.charactersIgnoringModifiers, modifiers: key.modifierFlags) {
            case .send(let termKey):
                send(termKey)
                if HardwareKeys.repeats(key.keyCode) { hold(termKey, code: key.keyCode) }
            case .copy:
                copySelection()
            case .paste:
                pasteFromPasteboard()
            case .swallow:
                break
            case .passThrough:
                unhandled.insert(press)
            }
        }
        if !unhandled.isEmpty { super.pressesBegan(unhandled, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        stopRepeating(presses)
        super.pressesEnded(presses, with: event)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        stopRepeating(presses)
        super.pressesCancelled(presses, with: event)
    }

    private func stopRepeating(_ presses: Set<UIPress>) {
        for press in presses {
            guard let code = press.key?.keyCode else { continue }
            heldKeys.removeValue(forKey: code)?.cancel()
        }
    }

    /// The system repeats text keys by itself, not arrows or backspace.
    private func hold(_ key: TermKey, code: UIKeyboardHIDUsage) {
        heldKeys[code]?.cancel()
        heldKeys[code] = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(400))
            while !Task.isCancelled {
                self?.terminal?.key(key: key)
                try? await Task.sleep(for: .milliseconds(40))
            }
        }
    }
}
