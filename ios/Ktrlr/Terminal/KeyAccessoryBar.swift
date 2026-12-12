import KtrlrCore
import UIKit

/// A key of the bar that is not a plain key: ctrl and alt stay armed until the next key carries them.
enum KeyBarModifier: Equatable {
    case ctrl
    case alt
}

enum KeyBarItem: Equatable {
    case modifier(KeyBarModifier)
    /// `id` names the button for UI tests and VoiceOver's key; `label` is what VoiceOver says.
    case key(id: String, title: String, label: String, key: TermKey)
}

/// What the bar holds. Each page has at most five items so no key is smaller than a finger needs.
enum KeyBarLayout {
    static func plain(_ code: TermKeyCode, shift: Bool = false) -> TermKey {
        TermKey(key: code, ctrl: false, alt: false, shift: shift)
    }

    private static func named(_ title: String, _ code: TermKeyCode, label: String? = nil) -> KeyBarItem {
        .key(id: title, title: title, label: label ?? title, key: plain(code))
    }

    private static func character(_ text: String) -> KeyBarItem { named(text, .character(text: text)) }

    static let pages: [[KeyBarItem]] = [
        [
            named("esc", .escape, label: "Escape"),
            .modifier(.ctrl),
            .modifier(.alt),
            named("tab", .tab, label: "Tab"),
            .key(id: "shift-tab", title: "\u{21E7}tab", label: "Shift Tab", key: plain(.tab, shift: true)),
        ],
        [
            named("\u{2190}", .left, label: "Left"),
            named("\u{2191}", .up, label: "Up"),
            named("\u{2193}", .down, label: "Down"),
            named("\u{2192}", .right, label: "Right"),
        ],
        [
            named("pgup", .pageUp, label: "Page up"),
            named("pgdn", .pageDown, label: "Page down"),
            named("home", .home, label: "Home"),
            named("end", .end, label: "End"),
        ],
        ["|", "~", "/", "-", "\\"].map(character),
        ["1", "2", "3"].map(character),
    ]

    static let enter = plain(.enter)
}

private extension UIFont {
    func width(of text: String) -> CGFloat { ceil((text as NSString).size(withAttributes: [.font: self]).width) }
}

/// One button of the bar. It restyles itself from the palette and its own state, so a theme change or an armed modifier is one
/// property away.
private final class BarButton: UIButton {
    var title: String?
    var symbol: String?
    var armed = false { didSet { setNeedsUpdateConfiguration() } }
    var emphasized = false { didSet { setNeedsUpdateConfiguration() } }
    var palette = KeyBar.Palette.fallback { didSet { setNeedsUpdateConfiguration() } }
    private static let horizontalInsets: CGFloat = 4
    private var laidOutWidth: CGFloat = 0

    // The font depends on the width the stack gives the key, which is known only after layout.
    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.width != laidOutWidth {
            laidOutWidth = bounds.width
            setNeedsUpdateConfiguration()
        }
    }

    init() {
        super.init(frame: .zero)
        configurationUpdateHandler = { [unowned self] _ in
            var configuration = UIButton.Configuration.plain()
            configuration.title = title
            configuration.image = symbol.flatMap { UIImage(systemName: $0) }
            configuration.baseForegroundColor = armed ? palette.accentInk : emphasized ? palette.accent : palette.ink
            // Explicitly clear, not nil: nil lets iOS 26 fill each key with the system tint, which drew every key as a blue blob.
            configuration.background.backgroundColor = armed ? palette.accent : .clear
            configuration.background.cornerRadius = 14
            configuration.background.visualEffect = nil
            configuration.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: Self.horizontalInsets / 2, bottom: 4, trailing: Self.horizontalInsets / 2)
            configuration.titleLineBreakMode = .byClipping
            let font = KeyBar.titleFont(title ?? "", fitting: bounds.width - Self.horizontalInsets)
            configuration.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attributes in
                var attributes = attributes
                attributes.font = font
                return attributes
            }
            self.configuration = configuration
            tintColor = configuration.baseForegroundColor
        }
        setNeedsUpdateConfiguration()
    }

    required init?(coder: NSCoder) { fatalError("BarButton is made in code") }
}

enum KeyBar {
    static let keyFontSize: CGFloat = 15
    static let smallestKeyFontSize: CGFloat = 10

    /// The key font at its normal size, or smaller when the label would not fit one line in `width` (a key is about 40 pt wide on an
    /// iPhone 15 Pro, and "\u{21E7}tab" is wider than that at 15 pt). Zero width, before layout, gives the normal size.
    static func titleFont(_ title: String, fitting width: CGFloat) -> UIFont {
        var size = keyFontSize
        while width > 0, size > smallestKeyFontSize, UIFont.systemFont(ofSize: size, weight: .medium).width(of: title) > width { size -= 0.5 }
        return .systemFont(ofSize: size, weight: .medium)
    }

    struct Palette {
        var pill: UIColor
        var border: UIColor
        var ink: UIColor
        var dim: UIColor
        var accent: UIColor
        var accentInk: UIColor

        /// Until a theme arrives: system colours, so a bar made before its first theme is still readable.
        static let fallback = Palette(pill: .secondarySystemBackground, border: .separator, ink: .label, dim: .tertiaryLabel, accent: .tintColor, accentInk: .white)

        init(pill: UIColor, border: UIColor, ink: UIColor, dim: UIColor, accent: UIColor, accentInk: UIColor) {
            self.pill = pill
            self.border = border
            self.ink = ink
            self.dim = dim
            self.accent = accent
            self.accentInk = accentInk
        }

        init(theme: Theme) {
            self.init(
                pill: UIColor(theme.color("raised")),
                border: UIColor(theme.color("panel_border")),
                ink: UIColor(theme.color("foreground")),
                dim: UIColor(theme.color("dim")),
                accent: UIColor(theme.color("accent")),
                accentInk: UIColor(theme.color("accent_foreground"))
            )
        }
    }
}

/// The bar at the bottom of a terminal, in two pills like the herdr app: the key row on the left, scrolling sideways a page at a
/// time with dots for the pages, and Enter, the keyboard toggle and the compose sheet on the right. It is the terminal's input
/// accessory view, so it rides above the software keyboard and, with the keyboard hidden, stays at the bottom of the screen.
final class KeyAccessoryBar: UIInputView, UIScrollViewDelegate {
    private static let pillHeight: CGFloat = 48
    private static let dotsHeight: CGFloat = 8

    private let send: (TermKey) -> Void
    var onToggleKeyboard: () -> Void = {}
    var onCompose: () -> Void = {}

    private let leftPill = UIView()
    private let rightPill = UIView()
    private let scroll = UIScrollView()
    private let dots = UIStackView()
    private var buttons: [BarButton] = []
    private let keyboardButton = BarButton()
    private var palette = KeyBar.Palette.fallback

    private(set) var armed: Set<KeyBarModifier> = [] {
        didSet {
            for (modifier, button) in modifierButtons {
                button.armed = armed.contains(modifier)
                button.accessibilityValue = armed.contains(modifier) ? "on" : "off"
                button.accessibilityTraits = armed.contains(modifier) ? [.button, .selected] : .button
            }
        }
    }
    private var modifierButtons: [KeyBarModifier: BarButton] = [:]
    private var keyboardShown = false

    var ctrlArmed: Bool { armed.contains(.ctrl) }
    var altArmed: Bool { armed.contains(.alt) }

    init(send: @escaping (TermKey) -> Void) {
        self.send = send
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: Self.pillHeight + 8), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        buildKeyRow()
        buildActions()
        layoutPills()
        apply(palette: .fallback)
        setKeyboardShown(false)
    }

    required init?(coder: NSCoder) { fatalError("KeyAccessoryBar is made in code") }

    override var intrinsicContentSize: CGSize { CGSize(width: UIView.noIntrinsicMetric, height: Self.pillHeight + 8) }

    /// The modifiers the next key carries; arming is spent.
    func takeModifiers() -> (ctrl: Bool, alt: Bool) {
        defer { armed = [] }
        return (ctrlArmed, altArmed)
    }

    func setKeyboardShown(_ shown: Bool) {
        keyboardShown = shown
        keyboardButton.symbol = shown ? "keyboard.chevron.compact.down" : "keyboard"
        keyboardButton.accessibilityLabel = shown ? "Hide keyboard" : "Show keyboard"
        keyboardButton.setNeedsUpdateConfiguration()
    }

    func apply(theme: Theme) { apply(palette: KeyBar.Palette(theme: theme)) }

    private func apply(palette new: KeyBar.Palette) {
        palette = new
        for pill in [leftPill, rightPill] {
            pill.backgroundColor = new.pill
            pill.layer.borderColor = new.border.cgColor
        }
        for button in buttons { button.palette = new }
        updateDots()
    }

    // MARK: Building

    private func buildKeyRow() {
        let content = UIStackView()
        content.translatesAutoresizingMaskIntoConstraints = false
        scroll.isPagingEnabled = true
        scroll.showsHorizontalScrollIndicator = false
        scroll.delegate = self
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            content.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            content.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            content.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
        ])
        for page in KeyBarLayout.pages {
            let row = UIStackView(arrangedSubviews: page.map(makeButton))
            row.distribution = .fillEqually
            row.spacing = 2
            content.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor).isActive = true
        }
        dots.spacing = 5
        dots.alignment = .center
        dots.translatesAutoresizingMaskIntoConstraints = false
        for _ in KeyBarLayout.pages {
            let dot = UIView()
            dot.layer.cornerRadius = 2
            dot.widthAnchor.constraint(equalToConstant: 4).isActive = true
            dot.heightAnchor.constraint(equalToConstant: 4).isActive = true
            dots.addArrangedSubview(dot)
        }
    }

    private func buildActions() {
        let enter = actionButton(id: "key-enter", symbol: "return", label: "Enter") { [unowned self] in send(KeyBarLayout.enter) }
        (enter as? BarButton)?.emphasized = true
        let keyboard = keyboardButton
        keyboard.accessibilityIdentifier = "key-keyboard"
        keyboard.addAction(UIAction { [unowned self] _ in onToggleKeyboard() }, for: .touchUpInside)
        buttons.append(keyboard)
        let compose = actionButton(id: "key-compose", symbol: "square.and.pencil", label: "Compose") { [unowned self] in onCompose() }
        let row = UIStackView(arrangedSubviews: [enter, keyboard, compose])
        row.distribution = .fillEqually
        row.translatesAutoresizingMaskIntoConstraints = false
        rightPill.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: rightPill.leadingAnchor, constant: 6),
            row.trailingAnchor.constraint(equalTo: rightPill.trailingAnchor, constant: -6),
            row.topAnchor.constraint(equalTo: rightPill.topAnchor, constant: 4),
            row.bottomAnchor.constraint(equalTo: rightPill.bottomAnchor, constant: -4),
            rightPill.widthAnchor.constraint(equalToConstant: 3 * 44 + 12),
        ])
    }

    private func layoutPills() {
        leftPill.addSubview(scroll)
        leftPill.addSubview(dots)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leftPill.leadingAnchor, constant: 8),
            scroll.trailingAnchor.constraint(equalTo: leftPill.trailingAnchor, constant: -8),
            scroll.topAnchor.constraint(equalTo: leftPill.topAnchor, constant: 4),
            scroll.bottomAnchor.constraint(equalTo: leftPill.bottomAnchor, constant: -(Self.dotsHeight + 4)),
            dots.centerXAnchor.constraint(equalTo: leftPill.centerXAnchor),
            dots.bottomAnchor.constraint(equalTo: leftPill.bottomAnchor, constant: -4),
            dots.heightAnchor.constraint(equalToConstant: Self.dotsHeight),
        ])
        let bar = UIStackView(arrangedSubviews: [leftPill, rightPill])
        bar.spacing = 8
        bar.translatesAutoresizingMaskIntoConstraints = false
        addSubview(bar)
        for pill in [leftPill, rightPill] {
            pill.layer.cornerRadius = Self.pillHeight / 2
            pill.layer.cornerCurve = .continuous
            pill.layer.borderWidth = 0.5
            pill.clipsToBounds = true
        }
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            bar.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            bar.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            bar.heightAnchor.constraint(equalToConstant: Self.pillHeight),
        ])
    }

    private func makeButton(_ item: KeyBarItem) -> UIView {
        let button = BarButton()
        switch item {
        case .modifier(let modifier):
            let name = modifier == .ctrl ? "ctrl" : "alt"
            button.title = name
            button.accessibilityIdentifier = "key-\(name)"
            button.accessibilityLabel = modifier == .ctrl ? "Control" : "Alt"
            button.accessibilityValue = "off"
            button.addAction(UIAction { [unowned self] _ in
                if armed.contains(modifier) { armed.remove(modifier) } else { armed.insert(modifier) }
            }, for: .touchUpInside)
            modifierButtons[modifier] = button
        case .key(let id, let title, let label, let key):
            button.title = title
            button.accessibilityIdentifier = "key-\(id)"
            button.accessibilityLabel = label
            button.addAction(UIAction { [unowned self] _ in send(key) }, for: .touchUpInside)
        }
        buttons.append(button)
        return button
    }

    private func actionButton(id: String, symbol: String, label: String, action: @escaping () -> Void) -> UIButton {
        let button = BarButton()
        button.symbol = symbol
        button.accessibilityIdentifier = id
        button.accessibilityLabel = label
        button.addAction(UIAction { _ in action() }, for: .touchUpInside)
        buttons.append(button)
        return button
    }

    // MARK: Page dots

    private var page: Int {
        let width = scroll.bounds.width
        return width > 0 ? min(max(0, Int((scroll.contentOffset.x / width).rounded())), KeyBarLayout.pages.count - 1) : 0
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) { updateDots() }

    private func updateDots() {
        for (index, dot) in dots.arrangedSubviews.enumerated() {
            dot.backgroundColor = index == page ? palette.ink : palette.dim
        }
    }
}
