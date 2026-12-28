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

/// The pages the sidebar and the marks lead to, pushed over the tree.
enum Place: Hashable {
    case needsYou
    case inbox
    /// A feed, by its id.
    case feed(String)
    /// A card, by its id.
    case card(String)
    case settings
    case machines
    case routes(UUID)
    case theme(dark: Bool)
    case lockAfter
    case licences
}

/// Where the person is: what is pushed over the tree, whether the sidebar is open, whether the Needs you page shows, and which session or
/// terminal is on screen. The banner reads it to stay quiet about what the person already sees, and writes it to open what a banner is about.
@MainActor @Observable
final class AppNavigation {
    var path = NavigationPath() {
        didSet { if path != oldValue { screen += 1 } }
    }
    private(set) var sidebarOpen = false {
        didSet { if sidebarOpen != oldValue { screen += 1 } }
    }
    /// Moves on each time another screen shows, so a banner can leave with the screen it came on.
    private(set) var screen = 0
    /// Moves on with each `open`, so opening the part a session was opened on before still leads back to it.
    private(set) var opened = 0
    private(set) var needsYouOnScreen = false
    private(set) var sessionOnScreen: String?
    private(set) var terminalOnScreen: String?

    var location: BannerLocation {
        BannerLocation(onNeedsYou: needsYouOnScreen, session: sessionOnScreen, terminal: terminalOnScreen, screen: screen)
    }

    /// Opens a screen from the tree. A second tap before the first screen is in does nothing, so the same screen is never pushed twice.
    func push(_ place: some Hashable) {
        guard path.isEmpty else { return }
        path.append(place)
    }

    /// Opens a page from the one that lies `depth` deep. As with `push`, a second tap does nothing.
    func push(_ place: Place, over depth: Int) {
        guard path.count == depth else { return }
        path.append(place)
    }

    /// Only the tree has a sidebar: a page or a chat over it owns the left edge for its back swipe.
    func openSidebar() {
        guard path.isEmpty else { return }
        sidebarOpen = true
    }

    func closeSidebar() {
        sidebarOpen = false
    }

    /// Closes the sidebar and pushes the page its row names.
    func go(to place: Place) {
        sidebarOpen = false
        push(place)
    }

    func open(session id: String) {
        open(SessionRef(id: id))
    }

    func open(_ session: SessionRef) {
        opened += 1
        sidebarOpen = false
        path = NavigationPath([session])
    }

    func open(terminal: LooseTerminalRef) {
        sidebarOpen = false
        path = NavigationPath([terminal])
    }

    /// Where a question is: its session or its terminal, else the page of all of them.
    func open(_ place: QuestionPlace?) {
        switch place {
        case .session(let session): open(session)
        case .looseTerminal(let terminal): open(terminal: terminal)
        case nil: showNeedsYou()
        }
    }

    func showTree() {
        sidebarOpen = false
        path = NavigationPath()
    }

    func showNeedsYou() {
        sidebarOpen = false
        path = NavigationPath([Place.needsYou])
    }

    func needsYouAppeared() { needsYouOnScreen = true }
    func needsYouDisappeared() { needsYouOnScreen = false }

    func sessionAppeared(_ id: String) { sessionOnScreen = id }
    func sessionDisappeared(_ id: String) { if sessionOnScreen == id { sessionOnScreen = nil } }
    func terminalAppeared(_ address: String) { terminalOnScreen = address }
    func terminalDisappeared(_ address: String) { if terminalOnScreen == address { terminalOnScreen = nil } }
}
