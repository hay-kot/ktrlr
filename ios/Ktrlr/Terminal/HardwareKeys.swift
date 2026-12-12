import KtrlrCore
import UIKit

/// What a hardware key press does in the terminal.
enum HardwareKeyAction: Equatable {
    case send(TermKey)
    case copy
    case paste
    /// A command chord the terminal has no use for: it must not type its letter.
    case swallow
    /// Plain characters reach `insertText`; modifier keys by themselves reach nobody.
    case passThrough
}

enum HardwareKeys {
    static func action(keyCode: UIKeyboardHIDUsage, charactersIgnoringModifiers: String, modifiers: UIKeyModifierFlags) -> HardwareKeyAction {
        let shift = modifiers.contains(.shift)
        let ctrl = modifiers.contains(.control)
        let alt = modifiers.contains(.alternate)
        if modifiers.contains(.command) {
            switch charactersIgnoringModifiers.lowercased() {
            case "c": return .copy
            case "v": return .paste
            default: return .swallow
            }
        }
        if let named = named(keyCode) {
            return .send(TermKey(key: named, ctrl: ctrl, alt: alt, shift: shift))
        }
        // Plain characters reach insertText; only chords with ctrl or alt need the key encoder.
        guard ctrl || alt, !charactersIgnoringModifiers.isEmpty else { return .passThrough }
        return .send(TermKey(key: .character(text: charactersIgnoringModifiers), ctrl: ctrl, alt: alt, shift: shift))
    }

    /// Keys that repeat while held: the system repeats only text, not these.
    static func repeats(_ keyCode: UIKeyboardHIDUsage) -> Bool {
        switch keyCode {
        case .keyboardUpArrow, .keyboardDownArrow, .keyboardLeftArrow, .keyboardRightArrow, .keyboardDeleteOrBackspace, .keyboardDeleteForward, .keyboardPageUp, .keyboardPageDown: true
        default: false
        }
    }

    private static func named(_ keyCode: UIKeyboardHIDUsage) -> TermKeyCode? {
        switch keyCode {
        case .keyboardUpArrow: .up
        case .keyboardDownArrow: .down
        case .keyboardLeftArrow: .left
        case .keyboardRightArrow: .right
        case .keyboardEscape: .escape
        case .keyboardTab: .tab
        case .keyboardReturnOrEnter: .enter
        case .keypadEnter: .enter
        case .keyboardDeleteOrBackspace: .backspace
        case .keyboardDeleteForward: .delete
        case .keyboardInsert: .insert
        case .keyboardHome: .home
        case .keyboardEnd: .end
        case .keyboardPageUp: .pageUp
        case .keyboardPageDown: .pageDown
        case .keyboardF1: .function(n: 1)
        case .keyboardF2: .function(n: 2)
        case .keyboardF3: .function(n: 3)
        case .keyboardF4: .function(n: 4)
        case .keyboardF5: .function(n: 5)
        case .keyboardF6: .function(n: 6)
        case .keyboardF7: .function(n: 7)
        case .keyboardF8: .function(n: 8)
        case .keyboardF9: .function(n: 9)
        case .keyboardF10: .function(n: 10)
        case .keyboardF11: .function(n: 11)
        case .keyboardF12: .function(n: 12)
        default: nil
        }
    }
}
