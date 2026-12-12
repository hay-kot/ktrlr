import KtrlrCore
import SwiftUI

/// What the screen's toolbar needs from the live view: whether the phone sets the terminal's size, and the fit action.
@MainActor @Observable
final class TerminalControl {
    var leads = false
    weak var view: TerminalView?

    func fit() { view?.fit() }
}

/// One live terminal. The terminal is closed when the screen goes away.
struct TerminalScreen: UIViewRepresentable {
    let control: TerminalControl
    let open: TerminalView.Open

    func makeUIView(context: Context) -> TerminalView {
        TerminalView(control: control, open: open)
    }

    func updateUIView(_ view: TerminalView, context: Context) {}

    static func dismantleUIView(_ view: TerminalView, coordinator: ()) {
        view.teardown()
    }
}

/// The screen with its title, a dark ground, no tab bar and the fit button.
struct TerminalPage: View {
    let title: String
    let open: TerminalView.Open
    @State private var control = TerminalControl()

    var body: some View {
        TerminalScreen(control: control, open: open)
            .background(Color(red: 0x11 / 255, green: 0x13 / 255, blue: 0x18 / 255))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar(.hidden, for: .tabBar)
            .toolbar {
                // Until the phone fits, the grid is the desktop's; after it, the desktop follows the phone.
                Button(control.leads ? "Phone leads" : "Fit to phone", systemImage: "iphone") { control.fit() }
                    .disabled(control.leads)
                    .accessibilityIdentifier("fit")
            }
    }
}
