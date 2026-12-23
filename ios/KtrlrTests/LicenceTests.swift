import XCTest

@testable import Ktrlr

final class LicenceTests: XCTestCase {
    private let rule = String(repeating: "-", count: 70)

    func testACrateWithTwoLicencesIsOneRowWithBothTexts() {
        let notices = """
            Title
            Input-SHA256: abc Cargo.lock

            \(rule)
            Apache License 2.0 (Apache-2.0)
              ring 0.17.14 https://example.com/ring
              alpha 1.0.0

            Apache text

            \(rule)
            ISC License (ISC)
              ring 0.17.14 https://example.com/ring

            ISC text

            \(rule)
            A font
            https://example.com/font

            --- font.txt ---
            Font text
            \(rule)
            More font text
            """
        let licences = Licence.parse(notices)
        XCTAssertEqual(licences.map(\.name), ["A font", "alpha 1.0.0", "ring 0.17.14"])
        XCTAssertEqual(licences.map(\.kinds), [[], ["Apache-2.0"], ["Apache-2.0", "ISC"]])
        XCTAssertEqual(licences[2].text, "https://example.com/ring\n\nApache text\n\nISC text")
        XCTAssertEqual(licences[0].text, "https://example.com/font\n\n--- font.txt ---\nFont text\n\(rule)\nMore font text", "a rule inside a text starts nothing")
    }

    func testTheAppCarriesTheLicencesOfWhatItIsBuiltWith() {
        let licences = Licence.bundled
        for name in ["russh ", "uniffi ", "Ghostty", "Symbols Nerd Font", "LobeHub"] {
            XCTAssertTrue(licences.contains { $0.name.hasPrefix(name) }, name)
        }
        for licence in licences {
            XCTAssertGreaterThan(licence.text.count, 200, licence.name)
        }
    }
}
