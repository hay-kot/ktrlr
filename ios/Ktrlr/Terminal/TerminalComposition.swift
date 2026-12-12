import UIKit

/// The text an input method is composing (Japanese kana, Chinese pinyin): it lives here until the person commits it, and only
/// then goes to the terminal. UIKit sees it as the whole of the text document, in UTF-16 offsets.
struct TerminalComposition: Equatable {
    private(set) var marked = ""
    private(set) var caret = 0

    var isComposing: Bool { !marked.isEmpty }
    var length: Int { marked.utf16.count }

    mutating func setMarked(_ text: String?, selected: NSRange) {
        marked = text ?? ""
        caret = min(max(0, selected.location), length)
    }

    mutating func moveCaret(to offset: Int) {
        caret = min(max(0, offset), length)
    }

    /// Takes the composed text out, for the terminal to type.
    mutating func commit() -> String? {
        defer { clear() }
        return isComposing ? marked : nil
    }

    mutating func clear() {
        marked = ""
        caret = 0
    }

    /// Backspace while composing edits the composition; true when it did.
    mutating func deleteBackward() -> Bool {
        guard isComposing else { return false }
        marked.removeLast()
        caret = length
        return true
    }

    func text(from start: Int, to end: Int) -> String {
        let utf16 = marked.utf16
        let lower = utf16.index(utf16.startIndex, offsetBy: min(max(0, start), length))
        let upper = utf16.index(utf16.startIndex, offsetBy: min(max(start, end), length))
        return String(utf16[lower..<upper]) ?? ""
    }
}

final class TermTextPosition: UITextPosition {
    let offset: Int

    init(_ offset: Int) { self.offset = offset }
}

final class TermTextRange: UITextRange {
    let from: TermTextPosition
    let to: TermTextPosition

    init(_ from: Int, _ to: Int) {
        self.from = TermTextPosition(min(from, to))
        self.to = TermTextPosition(max(from, to))
    }

    override var start: UITextPosition { from }
    override var end: UITextPosition { to }
    override var isEmpty: Bool { from.offset == to.offset }
}
