import SwiftUI

extension View {
    /// Hides the navigation bar and keeps the swipe back from the left edge, which the system turns off with it.
    func noNavigationBar() -> some View {
        toolbar(.hidden, for: .navigationBar).background(BackSwipe())
    }
}

/// Turns the swipe back on again each time a screen without a bar appears: the system turns it off on every push of one.
private struct BackSwipe: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}

    final class Controller: UIViewController {
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard let recognizer = navigationController?.interactivePopGestureRecognizer else { return }
            recognizer.delegate = Permission.shared
            recognizer.isEnabled = true
        }
    }

    /// One object for the life of the app: the recognizer holds its delegate weakly, and without one a swipe on the first screen would jam
    /// the stack, as does one that starts while another screen still moves in or out.
    private final class Permission: NSObject, UIGestureRecognizerDelegate {
        static let shared = Permission()

        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            var responder: UIResponder? = recognizer.view
            while let current = responder {
                if let stack = current as? UINavigationController { return stack.viewControllers.count > 1 && stack.transitionCoordinator == nil }
                responder = current.next
            }
            return false
        }
    }
}
