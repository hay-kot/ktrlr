import KtrlrCore
import SwiftUI

/// One live terminal, drawn in the colours of the theme on screen. A theme change recolours the open terminal; it does not
/// attach again. The terminal is closed, and so detached, when the screen goes away.
struct TerminalScreen: UIViewRepresentable {
    @Environment(\.theme) private var theme
    let open: TerminalView.Open

    func makeUIView(context: Context) -> TerminalView {
        TerminalView(open: open, palette: TermPalette(theme: theme))
    }

    func updateUIView(_ view: TerminalView, context: Context) {
        view.apply(palette: TermPalette(theme: theme))
    }

    static func dismantleUIView(_ view: TerminalView, coordinator: ()) {
        view.teardown()
    }
}

/// The screen with its title, the theme's ground and no tab bar.
struct TerminalPage: View {
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let title: String
    /// The terminal's address, so the banner knows the person is looking at it.
    var address: String?
    let open: TerminalView.Open

    var body: some View {
        TerminalScreen(open: open)
            .background(theme.color("background"))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar(.hidden, for: .tabBar)
            .onAppear { if let address { nav.terminalAppeared(address) } }
            .onDisappear { if let address { nav.terminalDisappeared(address) } }
    }
}
