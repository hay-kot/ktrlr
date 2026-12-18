import SwiftUI

/// The themes of one colour scheme. The pick is written to the key the root reads, so the app follows it at once.
struct ThemePickerScreen: View {
    let isDark: Bool
    @AppStorage(Appearance.darkThemeKey) private var darkTheme = Appearance.defaultDark
    @AppStorage(Appearance.lightThemeKey) private var lightTheme = Appearance.defaultLight

    var body: some View {
        ChoicePage(title: isDark ? "Dark theme" : "Light theme", options: options)
    }

    private var options: [ChoiceOption] {
        let appearance = Appearance(darkTheme: darkTheme, lightTheme: lightTheme)
        let picked = isDark ? appearance.resolvedDark.name : appearance.resolvedLight.name
        return (isDark ? Theme.dark : Theme.light).map { theme in
            ChoiceOption(id: theme.name, title: theme.name, identifier: "theme-\(theme.name)", isSelected: theme.name == picked) {
                if isDark { darkTheme = theme.name } else { lightTheme = theme.name }
            }
        }
    }
}
