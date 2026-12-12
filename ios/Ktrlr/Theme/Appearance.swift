import SwiftUI

/// Which colour scheme the app follows.
enum AppearanceMode: String, CaseIterable, Identifiable {
    case system
    case light
    case dark

    var id: String { rawValue }

    var title: String {
        switch self {
        case .system: "System"
        case .light: "Light"
        case .dark: "Dark"
        }
    }

    /// nil leaves the choice to the system.
    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// The person's appearance choices: a mode, and one theme for each colour scheme, so the system's switch at sunset changes the
/// theme with it. A name that is no longer shipped, or sits in the wrong half, falls back to the desktop's default for that half.
struct Appearance: Equatable {
    static let modeKey = "appearance.mode"
    static let darkThemeKey = "appearance.darkTheme"
    static let lightThemeKey = "appearance.lightTheme"
    static let defaultDark = "hive"
    static let defaultLight = "hive-light"

    var mode: AppearanceMode = .system
    var darkTheme = Appearance.defaultDark
    var lightTheme = Appearance.defaultLight

    init(mode: AppearanceMode = .system, darkTheme: String = Appearance.defaultDark, lightTheme: String = Appearance.defaultLight) {
        self.mode = mode
        self.darkTheme = darkTheme
        self.lightTheme = lightTheme
    }

    init(mode: String, darkTheme: String, lightTheme: String) {
        self.init(mode: AppearanceMode(rawValue: mode) ?? .system, darkTheme: darkTheme, lightTheme: lightTheme)
    }

    /// The scheme in force: the person's, or the system's while the mode is System.
    func scheme(system: ColorScheme) -> ColorScheme {
        mode.scheme ?? system
    }

    func theme(system: ColorScheme) -> Theme {
        scheme(system: system) == .dark ? resolvedDark : resolvedLight
    }

    var resolvedDark: Theme {
        Theme.named(darkTheme).flatMap { $0.isLight ? nil : $0 } ?? .hive
    }

    var resolvedLight: Theme {
        Theme.named(lightTheme).flatMap { $0.isLight ? $0 : nil } ?? .hiveLight
    }
}

/// Applies the person's appearance to what it wraps: the colour scheme, the theme environment, the accent and the ground. Every
/// window root (the app's, and the lock cover's) goes through it, so sheets, banners and the cover follow the same choice.
struct AppearanceRoot: ViewModifier {
    @AppStorage(Appearance.modeKey) private var mode = AppearanceMode.system.rawValue
    @AppStorage(Appearance.darkThemeKey) private var darkTheme = Appearance.defaultDark
    @AppStorage(Appearance.lightThemeKey) private var lightTheme = Appearance.defaultLight
    @Environment(\.colorScheme) private var system

    func body(content: Content) -> some View {
        let appearance = Appearance(mode: mode, darkTheme: darkTheme, lightTheme: lightTheme)
        let theme = appearance.theme(system: system)
        content
            .environment(\.theme, theme)
            .tint(theme.color("accent"))
            .preferredColorScheme(appearance.mode.scheme)
    }
}

extension View {
    func appearanceRoot() -> some View {
        modifier(AppearanceRoot())
    }

    /// A list or form on the theme's ground instead of the system's grouped grey.
    func themedList() -> some View {
        modifier(ThemedList())
    }

    /// The rows of a list section on the theme's surface. SwiftUI offers no list-wide row fill, so each section asks for it.
    func themedRows() -> some View {
        modifier(ThemedRows())
    }

    /// A plain screen on the theme's ground.
    func themedGround() -> some View {
        modifier(ThemedGround())
    }
}

private struct ThemedList: ViewModifier {
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background(theme.color("background"))
    }
}

private struct ThemedRows: ViewModifier {
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content.listRowBackground(theme.color("raised"))
    }
}

private struct ThemedGround: ViewModifier {
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        content.background(theme.color("background"))
    }
}

/// Settings > Appearance.
struct AppearanceSection: View {
    @AppStorage(Appearance.modeKey) private var mode = AppearanceMode.system.rawValue
    @AppStorage(Appearance.darkThemeKey) private var darkTheme = Appearance.defaultDark
    @AppStorage(Appearance.lightThemeKey) private var lightTheme = Appearance.defaultLight

    var body: some View {
        Section {
            Picker("Mode", selection: $mode) {
                ForEach(AppearanceMode.allCases) { Text($0.title).tag($0.rawValue) }
            }
            .accessibilityIdentifier("settings-appearance-mode")
            Picker("Dark theme", selection: $darkTheme) {
                ForEach(Theme.dark, id: \.name) { Text($0.name).tag($0.name) }
            }
            .accessibilityIdentifier("settings-dark-theme")
            Picker("Light theme", selection: $lightTheme) {
                ForEach(Theme.light, id: \.name) { Text($0.name).tag($0.name) }
            }
            .accessibilityIdentifier("settings-light-theme")
        } header: {
            Text("Appearance")
        } footer: {
            Text("System follows the iPhone's setting and uses the dark theme at night. The themes are the desktop's.")
        }
        .themedRows()
    }
}
