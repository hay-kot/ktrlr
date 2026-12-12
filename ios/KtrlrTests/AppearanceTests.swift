import SwiftUI
import XCTest

@testable import Ktrlr

final class AppearanceTests: XCTestCase {
    func testEveryDesktopThemeIsListedUnderItsHalf() {
        let names = Set(Theme.all.map(\.name))
        for expected in ["hive", "hive-light", "dracula", "nord", "gruvbox-light", "solarized-dark", "win98"] {
            XCTAssertTrue(names.contains(expected), expected)
        }
        XCTAssertEqual(names.count, Theme.all.count, "names are unique")
        XCTAssertEqual(Theme.dark.count + Theme.light.count, Theme.all.count)
        XCTAssertTrue(Theme.dark.contains { $0.name == "hive" })
        XCTAssertTrue(Theme.light.contains { $0.name == "hive-light" })
        XCTAssertFalse(Theme.dark.contains(where: \.isLight))
    }

    func testEveryThemeHasTheTokensTheAppReads() {
        let tokens = ["background", "foreground", "accent", "accent_foreground", "raised", "surface", "input", "code", "dim"]
            + StatusTable.agent.values.map(\.token)
        for theme in Theme.all {
            for token in tokens {
                XCTAssertNotNil(theme.tokens[token], "\(theme.name) has \(token)")
            }
        }
    }

    func testSystemModeFollowsTheSystemSchemeAndPicksThatHalfsTheme() {
        let appearance = Appearance(mode: .system, darkTheme: "dracula", lightTheme: "gruvbox-light")
        XCTAssertNil(appearance.mode.scheme)
        XCTAssertEqual(appearance.theme(system: .dark).name, "dracula")
        XCTAssertEqual(appearance.theme(system: .light).name, "gruvbox-light")
    }

    func testAForcedModeIgnoresTheSystemScheme() {
        let light = Appearance(mode: .light, darkTheme: "dracula", lightTheme: "paper")
        XCTAssertEqual(light.scheme(system: .dark), .light)
        XCTAssertEqual(light.theme(system: .dark).name, "paper")
        let dark = Appearance(mode: .dark, darkTheme: "nord", lightTheme: "paper")
        XCTAssertEqual(dark.scheme(system: .light), .dark)
        XCTAssertEqual(dark.theme(system: .light).name, "nord")
    }

    func testAnUnknownOrMisplacedThemeFallsBackToHive() {
        XCTAssertEqual(Appearance(darkTheme: "gone", lightTheme: "gone").resolvedDark.name, "hive")
        XCTAssertEqual(Appearance(darkTheme: "gone", lightTheme: "gone").resolvedLight.name, "hive-light")
        XCTAssertEqual(Appearance(darkTheme: "paper", lightTheme: "dracula").resolvedDark.name, "hive", "a light theme is not a dark one")
        XCTAssertEqual(Appearance(darkTheme: "paper", lightTheme: "dracula").resolvedLight.name, "hive-light")
    }

    func testAnUnknownModeWordMeansSystem() {
        XCTAssertEqual(Appearance(mode: "sepia", darkTheme: "hive", lightTheme: "hive-light").mode, .system)
        XCTAssertEqual(Appearance(mode: "dark", darkTheme: "hive", lightTheme: "hive-light").mode, .dark)
    }
}
