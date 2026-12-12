import KtrlrCore
import UIKit

/// The key row above the keyboard: keys a phone keyboard lacks, with a sticky ctrl.
final class KeyAccessoryBar: UIInputView {
    private let send: (TermKey) -> Void
    private let ctrlButton = UIButton(type: .system)
    private(set) var ctrlArmed = false {
        didSet { ctrlButton.configuration = Self.configuration("ctrl", filled: ctrlArmed) }
    }

    init(send: @escaping (TermKey) -> Void) {
        self.send = send
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: 44), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        ctrlButton.configuration = Self.configuration("ctrl", filled: false)
        ctrlButton.accessibilityIdentifier = "key-ctrl"
        ctrlButton.addAction(UIAction { [unowned self] _ in ctrlArmed.toggle() }, for: .touchUpInside)

        let keys: [(String, TermKeyCode)] = [("esc", .escape), ("tab", .tab)]
        let arrows: [(String, TermKeyCode)] = [("\u{2190}", .left), ("\u{2191}", .up), ("\u{2193}", .down), ("\u{2192}", .right)]
        let digits: [(String, TermKeyCode)] = ["1", "2", "3"].map { ($0, .character(text: $0)) }
        let buttons = keys.map(button) + [ctrlButton] + arrows.map(button) + digits.map(button)

        let stack = UIStackView(arrangedSubviews: buttons)
        stack.distribution = .fillEqually
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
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
