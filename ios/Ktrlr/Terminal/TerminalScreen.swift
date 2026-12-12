import KtrlrCore
import SwiftUI

/// One live terminal. The terminal is closed, and so detached, when the screen goes away.
struct TerminalScreen: UIViewRepresentable {
    let open: TerminalView.Open

    func makeUIView(context: Context) -> TerminalView {
        TerminalView(open: open)
    }

    func updateUIView(_ view: TerminalView, context: Context) {}

    static func dismantleUIView(_ view: TerminalView, coordinator: ()) {
        view.teardown()
    }
}

/// The screen with its title, a dark ground and no tab bar.
struct TerminalPage: View {
    @Environment(AppNavigation.self) private var nav
    let title: String
    /// The terminal's address, so the banner knows the person is looking at it.
    var address: String?
    let open: TerminalView.Open

    var body: some View {
        TerminalScreen(open: open)
            .background(Theme.hive.color("background"))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            // The title and back button follow the colour scheme; the ground is dark in both.
            .toolbarColorScheme(.dark, for: .navigationBar)
            .toolbar(.hidden, for: .tabBar)
            .onAppear { if let address { nav.terminalAppeared(address) } }
            .onDisappear { if let address { nav.terminalDisappeared(address) } }
    }
}
