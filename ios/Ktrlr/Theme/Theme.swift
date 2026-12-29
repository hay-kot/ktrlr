import SwiftUI

/// One of the desktop app's resolved themes (generated in `ThemeTokens.swift`) as SwiftUI colours. A view names a token and never
/// writes a literal colour.
struct Theme: Sendable, Equatable {
    let name: String
    let isLight: Bool
    let tokens: [String: String]

    init(_ definition: ThemeDefinition) {
        name = definition.name
        isLight = definition.isLight
        tokens = definition.tokens
    }

    static let all: [Theme] = ThemeTokens.all.map(Theme.init)
    static let hive = named("hive") ?? Theme(ThemeTokens.hive)
    static let hiveLight = named("hive-light") ?? Theme(ThemeTokens.hiveLight)

    static var dark: [Theme] { all.filter { !$0.isLight } }
    static var light: [Theme] { all.filter(\.isLight) }

    static func named(_ name: String) -> Theme? {
        all.first { $0.name == name }
    }

    func color(_ token: String) -> Color {
        Color(hex: tokens[token] ?? tokens["unknown"] ?? "#808080")
    }

    /// Near-black or white, whichever contrasts more with the fill `token` (WCAG relative luminance): the desktop's `ink_on`.
    func ink(on token: String) -> Color {
        let fill = luminance(hex: tokens[token] ?? "#808080")
        let dark = luminance(hex: "#121212")
        let contrast = { (a: Double, b: Double) in (max(a, b) + 0.05) / (min(a, b) + 0.05) }
        return contrast(fill, dark) >= contrast(fill, 1) ? Color(hex: "#121212") : .white
    }
}

private func luminance(hex: String) -> Double {
    var value: UInt64 = 0
    Scanner(string: String(hex.trimmingCharacters(in: CharacterSet(charactersIn: "#")).prefix(6))).scanHexInt64(&value)
    let channel = { (byte: UInt64) -> Double in
        let v = Double(byte & 0xff) / 255
        return v <= 0.03928 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
    }
    return 0.2126 * channel(value >> 16) + 0.7152 * channel(value >> 8) + 0.0722 * channel(value)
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

private struct ThemeKey: EnvironmentKey {
    static let defaultValue = Theme.hive
}

extension EnvironmentValues {
    /// The theme the person picked for the colour scheme on screen; `AppearanceRoot` sets it for every window.
    var theme: Theme {
        get { self[ThemeKey.self] }
        set { self[ThemeKey.self] = newValue }
    }
}
