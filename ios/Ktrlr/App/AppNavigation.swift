import KtrlrCore
import SwiftUI

enum AppTab {
    case needsYou, sessions, machines, settings
}

/// Where the person is: the selected tab, the Sessions stack and which session or terminal is on screen. The banner reads it to
/// stay quiet about what the person already sees, and writes it to open what a banner is about.
@MainActor @Observable
final class AppNavigation {
    var selection = AppTab.needsYou
    var sessionsPath = NavigationPath()
    private(set) var sessionOnScreen: String?
    private(set) var terminalOnScreen: String?

    var location: BannerLocation {
        BannerLocation(onNeedsYouTab: selection == .needsYou, session: sessionOnScreen, terminal: terminalOnScreen)
    }

    func open(session id: String) {
        open(SessionRef(id: id))
    }

    func open(_ session: SessionRef) {
        selection = .sessions
        sessionsPath = NavigationPath([session])
    }

    func open(terminal: LooseTerminalRef) {
        selection = .sessions
        sessionsPath = NavigationPath([terminal])
    }

    func showNeedsYou() {
        selection = .needsYou
    }

    func sessionAppeared(_ id: String) { sessionOnScreen = id }
    func sessionDisappeared(_ id: String) { if sessionOnScreen == id { sessionOnScreen = nil } }
    func terminalAppeared(_ address: String) { terminalOnScreen = address }
    func terminalDisappeared(_ address: String) { if terminalOnScreen == address { terminalOnScreen = nil } }
}
