import Foundation
import KtrlrCore

extension TermPalette {
    /// The terminal colours of a theme, from the same tokens the desktop's terminal reads (`src/vt.rs`).
    init(theme: Theme) {
        self.init(
            fg: theme.rgb("terminal_foreground"),
            bg: theme.rgb("background"),
            cursor: theme.rgb("cursor"),
            selection: theme.rgb("selection"),
            ansi: (0..<16).map { theme.rgb("ansi\($0)") }
        )
    }
}

extension Theme {
    /// A token as `0xrrggbb`; an alpha byte is dropped, because a terminal ground is opaque.
    func rgb(_ token: String) -> UInt32 {
        let digits = (tokens[token] ?? "#808080").trimmingCharacters(in: CharacterSet(charactersIn: "#"))
        return UInt32(digits.prefix(6), radix: 16) ?? 0x808080
    }
}
