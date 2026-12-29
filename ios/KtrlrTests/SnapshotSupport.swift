import KtrlrCore
import SwiftUI
import UIKit
import XCTest

@testable import Ktrlr

/// Draws a view in a window, in the dark style unless asked, so a view that cannot draw fails its test, and returns its size and the window.
/// `fitted` gives the view its own size within `space` and no safe area; otherwise the window is `space`, as a screen is.
/// A picture `<name>.png` is written only when the environment variable `folder` names a folder (pass it as TEST_RUNNER_<folder>).
@MainActor
func draw<V: View>(_ view: V, in space: CGSize, fitted: Bool = true, settle: TimeInterval = 0, style: UIUserInterfaceStyle = .dark, folder: String, name: String) -> (size: CGSize, window: UIWindow) {
    let host = UIHostingController(rootView: view)
    host.overrideUserInterfaceStyle = style
    if fitted { host.safeAreaRegions = [] }
    let size = fitted ? host.sizeThatFits(in: space) : space
    let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    let window = scene.map { UIWindow(windowScene: $0) } ?? UIWindow()
    window.frame = CGRect(origin: .zero, size: size)
    window.rootViewController = host
    window.makeKeyAndVisible()
    // Making the window visible resizes it to the screen.
    window.frame = CGRect(origin: .zero, size: size)
    host.view.frame = window.bounds
    host.view.layoutIfNeeded()
    let pictures = ProcessInfo.processInfo.environment[folder]
    // A picture for a person waits for the animations to end.
    let wait = pictures == nil ? settle : max(settle, 1)
    if wait > 0 { RunLoop.current.run(until: Date().addingTimeInterval(wait)) }
    // Taller than the largest texture, a window draws as one flat colour and the test would pass on a blank picture.
    XCTAssertLessThanOrEqual(size.height * window.screen.scale, largestTexture, "\(name) is taller than a picture can draw")
    let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
        window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
    }
    XCTAssertFalse(isFlat(image), "\(name) drew as one colour")
    if let pictures, let png = image.pngData() {
        try? FileManager.default.createDirectory(atPath: pictures, withIntermediateDirectories: true)
        try? png.write(to: URL(fileURLWithPath: pictures).appendingPathComponent("\(name).png"))
    }
    return (size, window)
}

/// About how many bytes of the main thread's stack `work` uses: the room below this call is painted, and what `work` changed was used.
/// A simulator can give the main thread more stack than an iPhone's 1 MiB, so a test there must measure and not wait for a crash.
@MainActor
func mainStackUse(of work: () -> Void) -> Int {
    let painted = 768 * 1024
    // The painting's own calls run right below this frame.
    let margin = 32 * 1024
    var here: UInt8 = 0
    let top = withUnsafeMutablePointer(to: &here) { Int(bitPattern: $0) }
    let area = UnsafeMutableRawBufferPointer(start: UnsafeMutableRawPointer(bitPattern: top - margin - painted), count: painted)
    let paint: UInt8 = 0xA5
    memset(area.baseAddress!, Int32(paint), painted)
    work()
    let untouched = area.firstIndex { $0 != paint } ?? painted
    return margin + painted - untouched
}

/// The tallest picture, in pixels, `drawHierarchy` draws: the GPU's largest texture.
let largestTexture: CGFloat = 8192

/// Whether a picture is one colour throughout, read on a grid of points.
func isFlat(_ image: UIImage) -> Bool {
    guard let cg = image.cgImage, let data = cg.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { return true }
    let pixel = cg.bitsPerPixel / 8
    let first = (bytes[0], bytes[1], bytes[2])
    for y in stride(from: 0, to: cg.height, by: max(1, cg.height / 200)) {
        for x in stride(from: 0, to: cg.width, by: max(1, cg.width / 50)) {
            let at = y * cg.bytesPerRow + x * pixel
            if (bytes[at], bytes[at + 1], bytes[at + 2]) != first { return false }
        }
    }
    return true
}

/// A question from a session that is not on screen, for the banner.
func bannerQuestion(_ id: String, session: String, title: String, question: String) -> NeedsYouItem {
    NeedsYouItem(
        id: id, source: .conversationQuestion, machine: "local", session: session, title: title, repo: "acme/recipes", terminal: nil, agent: "claude", question: question,
        options: [
            NeedsYouOption(label: "Allow", detail: nil, answer: .permission(session: session, agent: "claude", request: id, allow: true)),
            NeedsYouOption(label: "Deny", detail: nil, answer: .permission(session: session, agent: "claude", request: id, allow: false)),
        ],
        header: nil, multi: false, other: false, atMs: Int64(Date().timeIntervalSince1970 * 1000) - 60_000)
}

/// `content` with the banner over it as the root draws it, for the questions `store` has: the first one, and "+N more" for the rest.
@MainActor
func withBanner(_ content: some View, store: HubStore, center: BannerCenter) -> some View {
    center.update(BannerInput(hasLiveData: true, items: [], sessions: [], location: BannerLocation()))
    center.update(BannerInput(hasLiveData: true, items: store.bannerItems, sessions: [], location: BannerLocation()))
    return content
        .overlay(alignment: .top) { BannerHost() }
        .environment(center)
}
