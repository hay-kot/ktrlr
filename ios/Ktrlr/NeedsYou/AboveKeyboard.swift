import SwiftUI

extension View {
    /// Scrolls this whole view above the keyboard while `active`, a field and the button that sends it. SwiftUI by itself brings only the
    /// line with the cursor into view, and a `ScrollViewReader` reaches only the rows of a list, not a part of one.
    func keptAboveKeyboard(while active: Bool) -> some View {
        background(KeyboardClearance(active: active).accessibilityHidden(true))
    }
}

private struct KeyboardClearance: UIViewRepresentable {
    let active: Bool

    func makeUIView(context: Context) -> KeyboardClearanceView { KeyboardClearanceView() }
    func updateUIView(_ view: KeyboardClearanceView, context: Context) { view.active = active }
}

private final class KeyboardClearanceView: UIView {
    private static let gap: CGFloat = 8
    private var laidOut = CGSize.zero

    var active = false {
        didSet { if active, !oldValue { reveal() } }
    }

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        NotificationCenter.default.addObserver(self, selector: #selector(keyboardShown), name: UIResponder.keyboardDidShowNotification, object: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a nib") }

    @objc private func keyboardShown() { reveal() }

    /// The field grows with its text.
    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.size != laidOut else { return }
        laidOut = bounds.size
        reveal()
    }

    /// On the next turn, when the scroll view has the size of its new content and its own scroll to the cursor is done.
    private func reveal() {
        guard active else { return }
        DispatchQueue.main.async { [weak self] in self?.scroll() }
    }

    private func scroll() {
        guard active, window != nil, let scroller = sequence(first: superview, next: { $0?.superview }).lazy.compactMap({ $0 as? UIScrollView }).first else { return }
        var part = convert(bounds, to: scroller).insetBy(dx: 0, dy: -Self.gap)
        let room = scroller.bounds.inset(by: scroller.adjustedContentInset).height
        // With less room than it needs, as at a large text size, the end counts: the cursor and the button are there.
        if part.height > room {
            part.origin.y = part.maxY - room
            part.size.height = room
        }
        scroller.scrollRectToVisible(part, animated: true)
    }
}
