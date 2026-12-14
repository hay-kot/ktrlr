import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws the Needs you tab's header for each state of the link, on an iPhone 17 Pro width and a narrow one. The checks are on where
/// the title sits and what the capsule says; the pictures are written only when LINK_SNAPSHOTS names a folder (pass it as
/// TEST_RUNNER_LINK_SNAPSHOTS), for a person to look at.
@MainActor
final class LinkCapsuleSnapshotTests: XCTestCase {
    private let states: [(name: String, link: LinkState)] = [
        ("connected", .connected(kex: "k", postQuantum: true)),
        ("connecting", .connecting),
        ("reconnecting", .reconnecting),
        ("offline", .offline(reason: "the hub did not answer")),
    ]

    private func flush() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    private func store(link: LinkState) async -> HubStore {
        let hub = FakeHub()
        let store = HubStore { listener in
            hub.listener = listener
            return hub
        }
        // 22:13 local time is the widest a short time gets in most locales.
        let late = Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 11, hour: 22, minute: 13)) ?? Date()
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: Int64(late.timeIntervalSince1970 * 1000), sessions: [], machines: [], looseTerminals: [], needsYou: []))
        hub.listener?.onLink(link: link)
        await flush()
        return store
    }

    private func labels(in view: UIView) -> [UILabel] {
        (view as? UILabel).map { [$0] } ?? [] + view.subviews.flatMap(labels(in:))
    }

    /// Draws the tab and answers where the navigation bar's title is, in window coordinates.
    private func drawTitle(_ store: HubStore, width: CGFloat, name: String) -> CGRect? {
        let view = NeedsYouTab()
            .environment(store)
            .environment(AppNavigation())
            .environment(\.theme, .hive)
        let host = UIHostingController(rootView: view)
        host.overrideUserInterfaceStyle = .dark
        let size = CGSize(width: width, height: 300)
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        let window = scene.map { UIWindow(windowScene: $0) } ?? UIWindow()
        window.frame = CGRect(origin: .zero, size: size)
        window.rootViewController = host
        window.makeKeyAndVisible()
        host.view.frame = window.bounds
        host.view.layoutIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let folder = ProcessInfo.processInfo.environment["LINK_SNAPSHOTS"], let png = image.pngData() {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: folder).appendingPathComponent("link-\(name)-\(Int(width)).png"))
        }
        let title = labels(in: window).first { $0.text == "Needs you" }
        return title.map { $0.convert($0.bounds, to: window) }
    }

    func testTheTitleStaysCentredWhateverTheLinkSays() async throws {
        for width in [CGFloat(402), 375] {
            for state in states {
                let store = await store(link: state.link)
                let title = try XCTUnwrap(drawTitle(store, width: width, name: state.name), "the bar has a title at \(width) while \(state.name)")
                XCTAssertEqual(title.midX, width / 2, accuracy: 1, "the title is centred at \(width) while \(state.name)")
            }
        }
    }

    func testALiveLinkIsADotAndAnyOtherStateSaysSoInFewWords() {
        let read = Date(timeIntervalSince1970: 1_797_000_000)
        let time = read.formatted(date: .omitted, time: .shortened)
        XCTAssertNil(LinkCapsule.words(link: .connected(kex: "k", postQuantum: true), asOf: read))
        XCTAssertEqual(LinkCapsule.words(link: .connecting, asOf: nil), "Connecting")
        XCTAssertEqual(LinkCapsule.words(link: .reconnecting, asOf: read), "Connecting")
        XCTAssertEqual(LinkCapsule.words(link: .offline(reason: "x"), asOf: read), time)
        XCTAssertEqual(LinkCapsule.words(link: .offline(reason: "x"), asOf: nil), "Offline")
        XCTAssertEqual(LinkCapsule.sentence(link: .connected(kex: "k", postQuantum: true), route: "Home Wi-Fi", asOf: read), "Connected via Home Wi-Fi")
        XCTAssertEqual(LinkCapsule.sentence(link: .connected(kex: "k", postQuantum: true), route: nil, asOf: read), "Connected")
        XCTAssertEqual(LinkCapsule.sentence(link: .offline(reason: "x"), route: nil, asOf: read), "Offline, as of \(time)")
    }
}
