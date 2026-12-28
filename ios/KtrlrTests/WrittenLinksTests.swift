import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Links that an agent or a script wrote, against the pairing route that only something outside the app may take.
@MainActor
final class WrittenLinksTests: XCTestCase {
    private let pairing = encodePairing(pairing: Pairing(name: "Studio", user: "demo", host: "studio.local", port: 22, hostKey: "ssh-ed25519 AAAA", routes: []))

    func testAPairingLinkInMarkdownIsPlainText() {
        for link in [pairing, pairing.replacingOccurrences(of: "ktrlr://pair", with: "KTRLR://Pair"), "ktrlr:pair", "ktrlr://file/local/tmp/notes.md"] {
            guard case .paragraph(let runs)? = parseMarkdown(text: "Then [add this hub](\(link)) or [read more](https://example.com)").first else { return XCTFail("not a paragraph") }
            let styled = Markdown.inline(runs)
            XCTAssertEqual(styled.runs.compactMap(\.link), [URL(string: "https://example.com")!], "\(link) is no link")
            XCTAssertEqual(String(styled.characters), "Then add this hub or read more", "its words stay")
        }
    }

    func testALinkOfACardOrAQuestionIsNeverKtrlrsOwn() {
        XCTAssertNil(URL(written: pairing))
        XCTAssertNil(URL(written: "src/main.rs"))
        XCTAssertEqual(URL(written: "https://example.com/plan"), URL(string: "https://example.com/plan"))
        XCTAssertEqual(URL(written: "mailto:sam@example.com"), URL(string: "mailto:sam@example.com"))
    }

    func testAPairingLinkFromOutsideStillCarriesItsCode() throws {
        XCTAssertEqual(try XCTUnwrap(URL(string: pairing)).pairingCode, pairing)
        for other in ["ktrlr://file/local/tmp/notes.md", "https://pair#code"] {
            XCTAssertNil(try XCTUnwrap(URL(string: other)).pairingCode, other)
        }
    }

    /// Asks as a link in a `Text` or a button does. A refused link comes back as not accepted, and the system is not asked.
    func testNoViewCanOpenAKtrlrLink() async throws {
        let url = try XCTUnwrap(URL(string: pairing))
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let accepted = await withCheckedContinuation { answer in
            window.rootViewController = UIHostingController(rootView: Opener(url: url) { answer.resume(returning: $0) }.refusesKtrlrLinks())
            window.makeKeyAndVisible()
        }
        XCTAssertFalse(accepted)
        window.isHidden = true
    }
}

private struct Opener: View {
    @Environment(\.openURL) private var openURL
    let url: URL
    let answer: (Bool) -> Void

    var body: some View {
        Color.clear.onAppear { openURL(url, completion: answer) }
    }
}
