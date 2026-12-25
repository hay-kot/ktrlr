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
    var onTextEnd: (CGFloat) -> Void = { _ in }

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
        view.onTextEnd = onTextEnd
        view.hubLive = hubLive
    }

    static func dismantleUIView(_ view: TerminalView, coordinator: ()) {
        view.teardown()
    }
}

/// A live terminal with the sheet its Compose key opens.
struct ComposingTerminal: View {
    @Environment(HubStore.self) private var store
    /// The height at the bottom that something else lies over. The terminal keeps its size and slides up until its last text is clear of it.
    var covered: CGFloat = 0
    let open: TerminalView.Open
    @State private var handle = TerminalHandle()
    @State private var composing = false
    @State private var textEnd: CGFloat = 0

    var body: some View {
        GeometryReader { area in
            TerminalScreen(open: open, hubLive: store.isLive, handle: handle, onCompose: { composing = true }, onTextEnd: { textEnd = $0 })
                .offset(y: covered > 0 ? min(0, area.size.height - covered - textEnd) : 0)
        }
        .sheet(isPresented: $composing, onDismiss: { handle.view?.focusInput() }) {
            ComposeSheet { text, enter in handle.view?.sendComposed(text, enter: enter) }
        }
    }
}
