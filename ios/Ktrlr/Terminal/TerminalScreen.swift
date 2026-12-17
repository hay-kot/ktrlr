import KtrlrCore
import SwiftUI

/// One live terminal, drawn in the colours of the theme on screen. A theme change recolours the open terminal; it does not
/// attach again. The terminal is closed, and so detached, when the screen goes away.
struct TerminalScreen: UIViewRepresentable {
    @Environment(\.theme) private var theme
    let open: TerminalView.Open
    /// Whether the hub link is up, so a terminal that lost its connection opens again when the link returns.
    let hubLive: Bool
    var handle: TerminalHandle?
    var onCompose: () -> Void = {}

    func makeUIView(context: Context) -> TerminalView {
        let view = TerminalView(open: open, palette: TermPalette(theme: theme))
        view.hubLive = hubLive
        handle?.view = view
        view.apply(theme: theme)
        return view
    }

    func updateUIView(_ view: TerminalView, context: Context) {
        view.apply(palette: TermPalette(theme: theme))
        view.apply(theme: theme)
        view.onCompose = onCompose
        view.hubLive = hubLive
    }

    static func dismantleUIView(_ view: TerminalView, coordinator: ()) {
        view.teardown()
    }
}

/// A live terminal with the sheet its Compose key opens.
struct ComposingTerminal: View {
    @Environment(HubStore.self) private var store
    let open: TerminalView.Open
    @State private var handle = TerminalHandle()
    @State private var composing = false

    var body: some View {
        TerminalScreen(open: open, hubLive: store.isLive, handle: handle, onCompose: { composing = true })
            .sheet(isPresented: $composing, onDismiss: { handle.view?.focusInput() }) {
                ComposeSheet { text, enter in handle.view?.sendComposed(text, enter: enter) }
            }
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
        ComposingTerminal(open: open)
            .background(theme.color("background"))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar(.hidden, for: .tabBar)
            .onAppear { if let address { nav.terminalAppeared(address) } }
            .onDisappear { if let address { nav.terminalDisappeared(address) } }
    }
}
