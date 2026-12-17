import KtrlrCore
import SwiftUI

struct SessionRef: Hashable {
    let id: String
    /// The part to open on: its id, or the address of a terminal. Nil opens the part used last.
    var part: String?
}

struct LooseTerminalRef: Hashable {
    let address: String
    let name: String
    let machine: String
}

/// The screens behind the gear.
enum SettingsPlace: Hashable {
    case settings
    case machines
    case routes(UUID)
}

/// Where the person is: what is pushed over the tree, whether the tree is cut down to what needs them, and which session or terminal is
/// on screen. The banner reads it to stay quiet about what the person already sees, and writes it to open what a banner is about.
@MainActor @Observable
final class AppNavigation {
    var path = NavigationPath()
    var onlyNeedsYou = false
    /// Moves on with each `open`, so opening the part a session was opened on before still leads back to it.
    private(set) var opened = 0
    private(set) var sessionOnScreen: String?
    private(set) var terminalOnScreen: String?

    var location: BannerLocation {
        BannerLocation(onNeedsYou: path.isEmpty && onlyNeedsYou, session: sessionOnScreen, terminal: terminalOnScreen)
    }

    /// Opens a screen from the tree. A second tap before the first screen is in does nothing, so the same screen is never pushed twice.
    func push(_ place: some Hashable) {
        guard path.isEmpty else { return }
        path.append(place)
    }

    func open(session id: String) {
        open(SessionRef(id: id))
    }

    func open(_ session: SessionRef) {
        opened += 1
        path = NavigationPath([session])
    }

    func open(terminal: LooseTerminalRef) {
        path = NavigationPath([terminal])
    }

    func showTree() {
        onlyNeedsYou = false
        path = NavigationPath()
    }

    func showNeedsYou() {
        onlyNeedsYou = true
        path = NavigationPath()
    }

    func sessionAppeared(_ id: String) { sessionOnScreen = id }
    func sessionDisappeared(_ id: String) { if sessionOnScreen == id { sessionOnScreen = nil } }
    func terminalAppeared(_ address: String) { terminalOnScreen = address }
    func terminalDisappeared(_ address: String) { if terminalOnScreen == address { terminalOnScreen = nil } }
}
