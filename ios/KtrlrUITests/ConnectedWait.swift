import XCTest

extension XCUIApplication {
    /// Waits until the link capsule says the hub is connected. The capsule is a dot with no text while connected, so this reads
    /// its accessibility label.
    func waitUntilConnected(file: StaticString = #filePath, line: UInt = #line) {
        let connected = descendants(matching: .any).matching(NSPredicate(format: "identifier == 'link-capsule' AND label BEGINSWITH 'Connected'")).firstMatch
        XCTAssertTrue(connected.waitForExistence(timeout: 60), "the link capsule says Connected", file: file, line: line)
    }
}
