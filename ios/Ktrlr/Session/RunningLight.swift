import SwiftUI

extension View {
    /// The words of what runs now, with a light that moves through them, as on the desktop (`src/ui/running_light.rs`). The words take
    /// their colour from here: `rest`, or with the light on the bright tone under a cover that dims it to `rest`. With Reduce Motion they
    /// are plain, so a row whose only sign of running is the light needs a mark then.
    func runningLight(_ on: Bool = true, rest: String) -> some View {
        modifier(RunningLight(on: on, rest: rest))
    }
}

private struct RunningLight: ViewModifier {
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let on: Bool
    let rest: String

    func body(content: Content) -> some View {
        let lit = on && !reduceMotion
        let bright = theme.color("foreground"), behind = theme.color("background")
        content
            .foregroundStyle(lit ? bright : theme.color(rest))
            .overlay {
                if lit {
                    LightCover(color: UIColor(behind), opacity: LightPath.coverOpacity(bright: UIColor(bright), rest: UIColor(theme.color(rest)), behind: UIColor(behind)))
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
    }
}

enum LightPath {
    /// How wide the light is, from dim through bright to dim.
    static let band: CGFloat = 72

    /// Where the middle of the light starts and ends: just outside the words, where the easing is slowest. That is the pause between passes.
    static func ends(width: CGFloat) -> (from: CGFloat, to: CGFloat) {
        (-band / 2, width + band / 2)
    }

    /// Wide enough to hide the words at both ends of the path.
    static func coverWidth(_ width: CGFloat) -> CGFloat {
        2 * width + 2 * band
    }

    /// How opaque a cover in `behind` must be for `bright` words under it to read as `rest`.
    static func coverOpacity(bright: UIColor, rest: UIColor, behind: UIColor) -> CGFloat {
        let (b, r, g) = (parts(bright), parts(rest), parts(behind))
        var along: CGFloat = 0, whole: CGFloat = 0
        for i in 0..<3 {
            along += (b[i] - r[i]) * (b[i] - g[i])
            whole += (b[i] - g[i]) * (b[i] - g[i])
        }
        return whole < 0.0001 ? 0 : min(max(along / whole, 0), 0.95)
    }

    private static func parts(_ color: UIColor) -> [CGFloat] {
        var (r, g, b, a): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        color.getRed(&r, green: &g, blue: &b, alpha: &a)
        return [r, g, b]
    }
}

private struct LightCover: UIViewRepresentable {
    let color: UIColor
    let opacity: CGFloat

    func makeUIView(context: Context) -> LightCoverView { LightCoverView() }

    func updateUIView(_ view: LightCoverView, context: Context) {
        view.paint(color.withAlphaComponent(opacity))
    }
}

/// Core Animation moves the cover in the render server, so a light that runs for minutes draws no SwiftUI view again.
final class LightCoverView: UIView {
    private let cover = CAGradientLayer()
    private var width: CGFloat = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        clipsToBounds = true
        cover.startPoint = CGPoint(x: 0, y: 0.5)
        cover.endPoint = CGPoint(x: 1, y: 0.5)
        layer.addSublayer(cover)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used from a storyboard") }

    func paint(_ color: UIColor) {
        let stops: [CGFloat] = [1, 1, 0.84, 0.5, 0.16, 0, 0.16, 0.5, 0.84, 1, 1]
        withoutActions { cover.colors = stops.map { color.withAlphaComponent(color.cgColor.alpha * $0).cgColor } }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width != width || cover.bounds.height != bounds.height else { return }
        width = bounds.width
        let size = LightPath.coverWidth(width)
        let half = LightPath.band / size / 2
        withoutActions {
            cover.bounds = CGRect(x: 0, y: 0, width: size, height: bounds.height)
            cover.position = CGPoint(x: LightPath.ends(width: width).from, y: bounds.midY)
            cover.locations = [0] + stride(from: -1.0, through: 1.0, by: 0.25).map { NSNumber(value: 0.5 + $0 * half) } + [1]
        }
        move()
    }

    /// A layer loses its animations when it leaves the window.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        move()
    }

    private func move() {
        cover.removeAnimation(forKey: "light")
        guard window != nil, width > 0 else { return }
        let path = LightPath.ends(width: width)
        let pass = CABasicAnimation(keyPath: "position.x")
        pass.fromValue = path.from
        pass.toValue = path.to
        pass.duration = 2
        pass.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        pass.repeatCount = .infinity
        // Else the light stands still after the app was in the background.
        pass.isRemovedOnCompletion = false
        cover.add(pass, forKey: "light")
    }

    private func withoutActions(_ body: () -> Void) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        body()
        CATransaction.commit()
    }
}
