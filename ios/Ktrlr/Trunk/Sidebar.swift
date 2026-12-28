import KtrlrCore
import SwiftUI

/// The places of the app, as a drawer over the tree: it opens from the sidebar button or from a swipe from the left edge, and closes by
/// a tap on the scrim, a drag to the left, a pick or the VoiceOver escape. Its width is fixed, as drawn: it is not a panel to resize.
struct SidebarHost<Content: View>: View {
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ViewBuilder let content: Content
    /// How far open a finger holds the drawer, from 0 to 1; nil while no finger does.
    @State private var drag: CGFloat?
    /// False again when the drag ends or the system takes it away, which never reaches onEnded.
    @GestureState private var isClosing = false
    @State private var containerWidth: CGFloat = 402

    private var width: CGFloat { SidebarLayout.width(in: containerWidth) }
    private var progress: CGFloat { drag ?? (nav.sidebarOpen ? 1 : 0) }
    private var motion: Animation { reduceMotion ? .easeOut(duration: 0.12) : .snappy }

    var body: some View {
        ZStack(alignment: .leading) {
            content
                .accessibilityHidden(nav.sidebarOpen)
            // Closed, the drawer is not in the tree at all: offscreen views would still be there for VoiceOver.
            if drag != nil || nav.sidebarOpen {
                scrim
                    .transition(.opacity)
                panel
                    .transition(reduceMotion ? .opacity : .move(edge: .leading))
            }
        }
        .animation(motion, value: nav.sidebarOpen)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { containerWidth = $0 }
        .onChange(of: isClosing) { _, isClosing in
            if !isClosing, drag != nil { settle(open: nav.sidebarOpen) }
        }
        .gesture(
            SidebarEdgePan(
                canBegin: { nav.path.isEmpty && !nav.sidebarOpen },
                moved: { drag = SidebarLayout.progress(translation: $0, width: width) },
                ended: { translation, velocity in
                    settle(open: SidebarLayout.opens(translation: translation, velocity: velocity, width: width))
                }))
    }

    private var scrim: some View {
        Button { settle(open: false) } label: {
            theme.color("scrim").opacity(progress).ignoresSafeArea().contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Close the sidebar")
        .accessibilityIdentifier("sidebar-scrim")
        .gesture(closeDrag)
    }

    private var panel: some View {
        SidebarPanel()
            .frame(width: width)
            .frame(maxHeight: .infinity)
            .background(theme.color("section_header"), ignoresSafeAreaEdges: .all)
            .overlay(alignment: .trailing) { Rectangle().fill(theme.color("border")).frame(width: 0.5).ignoresSafeArea() }
            .offset(x: reduceMotion ? 0 : (progress - 1) * width)
            .opacity(reduceMotion ? progress : 1)
            .accessibilityAddTraits(.isModal)
            .accessibilityAction(.escape) { settle(open: false) }
            .gesture(closeDrag)
    }

    private var closeDrag: some Gesture {
        DragGesture(minimumDistance: 12)
            .updating($isClosing) { _, isClosing, _ in isClosing = true }
            .onChanged { value in
                guard nav.sidebarOpen, value.translation.width < 0 else { return }
                drag = SidebarLayout.progress(translation: width + value.translation.width, width: width)
            }
            .onEnded { value in
                guard nav.sidebarOpen else { return }
                let travelled = width + value.predictedEndTranslation.width
                settle(open: SidebarLayout.opens(translation: travelled, velocity: 0, width: width))
            }
    }

    private func settle(open: Bool) {
        withAnimation(motion) {
            drag = nil
            if open { nav.openSidebar() } else { nav.closeSidebar() }
        }
    }
}

/// The geometry and the decisions of the drawer, apart from the views so they can be tested.
enum SidebarLayout {
    static let preferredWidth: CGFloat = 304
    static let widestShare: CGFloat = 0.8

    static func width(in container: CGFloat) -> CGFloat {
        min(preferredWidth, container * widestShare)
    }

    /// How far open a finger that moved `translation` from the closed state has the drawer.
    static func progress(translation: CGFloat, width: CGFloat) -> CGFloat {
        guard width > 0 else { return 0 }
        return min(1, max(0, translation / width))
    }

    /// Whether the drawer settles open: past the middle, or flicked to the right with some way travelled. Where the finger would have
    /// come to rest decides, so a short flick counts.
    static func opens(translation: CGFloat, velocity: CGFloat, width: CGFloat) -> Bool {
        let rest = translation + velocity * 0.15
        return progress(translation: rest, width: width) > 0.5
    }
}

private struct SidebarPanel: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("ktrlr")
                .font(.body.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .padding(.horizontal, 16)
                .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
                .overlay(alignment: .bottom) { Hairline() }
                .keepsBannerBelow()
            row("Needs you", symbol: "exclamationmark.triangle", identifier: "sidebar-needs-you", count: store.needsYouCount) { nav.go(to: .needsYou) }
            SidebarRow(title: "Inbox", symbol: "tray", unread: store.unreadCards) { nav.go(to: .inbox) }
                .accessibilityIdentifier("sidebar-inbox")
            row("Sessions", symbol: "square.stack", identifier: "sidebar-sessions", isSelected: true) { nav.closeSidebar() }
            row("Machines", symbol: "server.rack", identifier: "sidebar-machines") { nav.go(to: .machines) }
            row("Settings", symbol: "gearshape", identifier: "sidebar-settings") { nav.go(to: .settings) }
            Spacer(minLength: 0)
        }
    }

    private func row(_ title: String, symbol: String, identifier: String, count: Int = 0, isSelected: Bool = false, action: @escaping () -> Void) -> some View {
        SidebarRow(title: title, symbol: symbol, count: count, isSelected: isSelected, action: action)
            .accessibilityIdentifier(identifier)
    }
}

private struct SidebarRow: View {
    @Environment(\.theme) private var theme
    @ScaledMetric(relativeTo: .body) private var height: CGFloat = 52
    @ScaledMetric(relativeTo: .body) private var iconWidth: CGFloat = 28
    let title: String
    let symbol: String
    var count = 0
    /// Unread cards, which ask for nothing: they get the quiet pill.
    var unread: UInt64 = 0
    var isSelected = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Image(systemName: symbol)
                    .font(.body.weight(.medium))
                    .foregroundStyle(theme.color(isSelected ? "foreground" : "muted"))
                    .frame(width: iconWidth)
                    .accessibilityHidden(true)
                Text(title)
                    .font(.body.weight(isSelected ? .semibold : .regular))
                    .foregroundStyle(theme.color("foreground"))
                    .lineLimit(1)
                Spacer(minLength: 8)
                if count > 0 {
                    Text("\(count)")
                        .font(.footnote.weight(.semibold))
                        .monospacedDigit()
                        .foregroundStyle(theme.color("badge_foreground"))
                        .padding(.horizontal, 8)
                        .frame(minWidth: 24, minHeight: 24)
                        .background(theme.color(StatusTable.agent["blocked"]?.token ?? "unknown"), in: Capsule())
                        .accessibilityHidden(true)
                }
                if unread > 0 { UnreadPill(label: unreadLabel(unread: unread)) }
            }
            .padding(.horizontal, 16)
            .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
            .background(isSelected ? theme.color("selected") : .clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(spoken)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    private var spoken: String {
        if count > 0 { return "\(title), \(count == 1 ? "1 needs you" : "\(count) need you")" }
        return unread > 0 ? "\(title), \(unread) unread" : title
    }
}

/// A swipe from the left edge of the screen. It is UIKit's edge pan because the system's own recognizers also read that edge, and this one
/// has to begin only while nothing is pushed: over a page or a chat the edge belongs to the swipe back.
struct SidebarEdgePan: UIGestureRecognizerRepresentable {
    let canBegin: () -> Bool
    let moved: (CGFloat) -> Void
    let ended: (CGFloat, CGFloat) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator(canBegin: canBegin) }

    func makeUIGestureRecognizer(context: Context) -> UIScreenEdgePanGestureRecognizer {
        let pan = UIScreenEdgePanGestureRecognizer()
        pan.edges = .left
        pan.delegate = context.coordinator
        return pan
    }

    func updateUIGestureRecognizer(_ pan: UIScreenEdgePanGestureRecognizer, context: Context) {
        context.coordinator.canBegin = canBegin
    }

    func handleUIGestureRecognizerAction(_ pan: UIScreenEdgePanGestureRecognizer, context: Context) {
        let x = pan.translation(in: pan.view).x
        switch pan.state {
        case .began, .changed: moved(x)
        case .ended: ended(x, pan.velocity(in: pan.view).x)
        case .cancelled, .failed: ended(0, 0)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var canBegin: () -> Bool

        init(canBegin: @escaping () -> Bool) { self.canBegin = canBegin }

        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            canBegin() && recognizer.view?.window?.rootViewController?.presentedViewController == nil
        }
    }
}
