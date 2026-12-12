import KtrlrCore
import XCTest
@testable import Ktrlr

final class TerminalPaletteTests: XCTestCase {
    func testHiveGivesTheDesktopsTerminalColours() {
        let palette = TermPalette(theme: .hive)
        XCTAssertEqual(palette.bg, 0x111318)
        XCTAssertEqual(palette.fg, 0xc9ccd1)
        XCTAssertEqual(palette.cursor, 0xe5a33a)
        XCTAssertEqual(palette.selection, 0x614b26)
        XCTAssertEqual(palette.ansi.count, 16)
        XCTAssertEqual(palette.ansi[1], 0xef6b6b)
    }

    func testEveryThemeGivesSixteenAnsiColoursAndItsOwnGround() {
        for theme in Theme.all {
            let palette = TermPalette(theme: theme)
            XCTAssertEqual(palette.ansi.count, 16, theme.name)
            XCTAssertEqual(palette.bg, theme.rgb("background"), theme.name)
        }
    }

    func testALightThemeGetsALightGroundAndADarkThemeADarkOne() {
        func luminance(_ rgb: UInt32) -> Double {
            (0.299 * Double((rgb >> 16) & 0xff) + 0.587 * Double((rgb >> 8) & 0xff) + 0.114 * Double(rgb & 0xff)) / 255
        }
        XCTAssertGreaterThan(luminance(TermPalette(theme: .hiveLight).bg), 0.5)
        XCTAssertLessThan(luminance(TermPalette(theme: .hive).bg), 0.5)
        XCTAssertNotEqual(TermPalette(theme: .hive), TermPalette(theme: .hiveLight))
    }

    func testAnAlphaByteIsDropped() {
        let theme = Theme(ThemeDefinition(name: "t", isLight: false, tokens: ["background": "#11223344"]))
        XCTAssertEqual(theme.rgb("background"), 0x112233)
    }
}
