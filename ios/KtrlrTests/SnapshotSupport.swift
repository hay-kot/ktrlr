import SwiftUI
import UIKit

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
    let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
        window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
    }
    if let pictures, let png = image.pngData() {
        try? FileManager.default.createDirectory(atPath: pictures, withIntermediateDirectories: true)
        try? png.write(to: URL(fileURLWithPath: pictures).appendingPathComponent("\(name).png"))
    }
    return (size, window)
}
