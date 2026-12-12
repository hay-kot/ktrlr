import SwiftUI

/// The desktop app's resolved theme tokens (hive and hive-light, generated in `ThemeTokens.swift`) as SwiftUI colours. A view names
/// a token and never writes a literal colour.
struct Theme: Sendable {
    let tokens: [String: String]

    static let hive = Theme(tokens: ThemeTokens.hive)
    static let hiveLight = Theme(tokens: ThemeTokens.hiveLight)

    static func resolved(for scheme: ColorScheme) -> Theme {
        scheme == .dark ? .hive : .hiveLight
    }

    func color(_ token: String) -> Color {
        Color(hex: tokens[token] ?? tokens["unknown"] ?? "#808080")
    }
}

extension Color {
    /// `#rrggbb` or `#rrggbbaa`.
    init(hex: String) {
        let digits = hex.trimmingCharacters(in: CharacterSet(charactersIn: "#"))
        var value: UInt64 = 0
        Scanner(string: digits).scanHexInt64(&value)
        let hasAlpha = digits.count == 8
        let alpha = hasAlpha ? Double(value & 0xff) / 255 : 1
        let rgb = hasAlpha ? value >> 8 : value
        self.init(.sRGB, red: Double((rgb >> 16) & 0xff) / 255, green: Double((rgb >> 8) & 0xff) / 255, blue: Double(rgb & 0xff) / 255, opacity: alpha)
    }
}

extension EnvironmentValues {
    /// The theme that matches the colour scheme.
    var theme: Theme { Theme.resolved(for: colorScheme) }
}
