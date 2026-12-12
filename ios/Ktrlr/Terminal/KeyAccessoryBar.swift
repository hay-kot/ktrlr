import KtrlrCore
import UIKit

/// The key row above the keyboard: keys a phone keyboard lacks, with a sticky ctrl. The first ten keys fit the screen; the
/// symbols and paging keys follow them and scroll into view, so no key is smaller than the row's height needs.
final class KeyAccessoryBar: UIInputView {
    private let send: (TermKey) -> Void
    private let ctrlButton = UIButton(type: .system)
    private(set) var ctrlArmed = false {
        didSet {
            ctrlButton.configuration = Self.configuration("ctrl", filled: ctrlArmed)
            ctrlButton.accessibilityValue = ctrlArmed ? "on" : "off"
            ctrlButton.accessibilityTraits = ctrlArmed ? [.button, .selected] : .button
        }
    }

    init(send: @escaping (TermKey) -> Void) {
        self.send = send
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: 44), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        ctrlButton.configuration = Self.configuration("ctrl", filled: false)
        ctrlButton.accessibilityIdentifier = "key-ctrl"
        ctrlButton.accessibilityLabel = "Control"
        ctrlButton.accessibilityValue = "off"
        ctrlButton.addAction(UIAction { [unowned self] _ in ctrlArmed.toggle() }, for: .touchUpInside)

        let main: [(String, TermKeyCode)] = [("esc", .escape), ("tab", .tab)]
        let arrows: [(String, TermKeyCode)] = [("\u{2190}", .left), ("\u{2191}", .up), ("\u{2193}", .down), ("\u{2192}", .right)]
        let digits: [(String, TermKeyCode)] = ["1", "2", "3"].map { ($0, .character(text: $0)) }
        let symbols: [(String, TermKeyCode)] = ["|", "~", "/", "-", "\\"].map { ($0, .character(text: $0)) }
        let paging: [(String, TermKeyCode)] = [("pgup", .pageUp), ("pgdn", .pageDown), ("home", .home), ("end", .end)]
        let buttons = main.map(button) + [ctrlButton] + arrows.map(button) + digits.map(button) + (symbols + paging).map(button)

        let stack = UIStackView(arrangedSubviews: buttons)
        stack.spacing = 3
        stack.translatesAutoresizingMaskIntoConstraints = false
        for button in buttons {
            button.widthAnchor.constraint(equalToConstant: 36).isActive = true
        }
        let scroll = UIScrollView()
        scroll.showsHorizontalScrollIndicator = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -4),
            stack.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor, constant: -8),
        ])
    }

    required init?(coder: NSCoder) { fatalError("KeyAccessoryBar is made in code") }

    override var intrinsicContentSize: CGSize { CGSize(width: UIView.noIntrinsicMetric, height: 44) }

    /// True once if ctrl was armed: the next key carries it.
    func takeCtrl() -> Bool {
        defer { ctrlArmed = false }
        return ctrlArmed
    }

    private func button(_ title: String, _ code: TermKeyCode) -> UIButton {
        let button = UIButton(type: .system)
        button.configuration = Self.configuration(title, filled: false)
        button.accessibilityIdentifier = "key-\(title)"
        button.addAction(UIAction { [unowned self] _ in send(TermKey(key: code, ctrl: false, alt: false, shift: false)) }, for: .touchUpInside)
        return button
    }

    private static func configuration(_ title: String, filled: Bool) -> UIButton.Configuration {
        var configuration: UIButton.Configuration = filled ? .filled() : .gray()
        configuration.title = title
        configuration.cornerStyle = .medium
        configuration.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 2, bottom: 4, trailing: 2)
        return configuration
    }
}
