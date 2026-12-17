import KtrlrCore
import SwiftUI

/// The one row over every chat and terminal: back, this part, its session in the quiet tone, the mark that another part asks, the arrow
/// that opens the branch, and the dots. While the branch is open it names the session in full.
struct BranchHeader<Actions: View>: View {
    @Environment(\.theme) private var theme
    @Environment(\.dismiss) private var dismiss
    /// The program of the part on screen; nil when the session has no part.
    var program: String?
    let title: String
    var detail: String?
    let spoken: String
    /// Whether the branch is open; nil for a terminal without a session, which has none.
    var isOpen: Binding<Bool>?
    /// Whether the session has other parts. The mark keeps its place then, so the names do not move when a question comes or goes.
    var hasOtherParts = false
    /// Goes to the part that waits longest. Nil when no other part asks.
    var showAsking: (() -> Void)?
    /// How far a swipe has moved the names.
    var offset: CGFloat = 0
    var swipe: HeaderSwipe?
    /// Set while the name in this row is renamed.
    var renaming: SessionLifecycle?
    @ViewBuilder let actions: Actions

    private var opened: Bool { isOpen?.wrappedValue == true }

    var body: some View {
        HStack(spacing: 0) {
            Button { dismiss() } label: { icon("chevron.left") }
                .buttonStyle(.plain)
                .accessibilityLabel("Back")
                .accessibilityIdentifier("branch-back")
                .allowsHitTesting(renaming == nil)
            names
            if !opened, hasOtherParts || showAsking != nil {
                Button { showAsking?() } label: {
                    AskMark().frame(width: 48, height: 48).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Another part needs you")
                .accessibilityHint("Opens it")
                .accessibilityIdentifier("branch-asks")
                .opacity(showAsking == nil ? 0 : 1)
                .disabled(showAsking == nil)
                .accessibilityHidden(showAsking == nil)
                .allowsHitTesting(renaming == nil)
            }
            if let isOpen {
                Button { isOpen.wrappedValue.toggle() } label: { icon(opened ? "chevron.up" : "chevron.down") }
                    .buttonStyle(.plain)
                    .accessibilityHidden(true)
                    .allowsHitTesting(renaming == nil)
            }
            actions.allowsHitTesting(renaming == nil)
        }
        .frame(minHeight: 48)
        // Two names share one row, so past this size they would shorten to a few letters. As in the system's own bars, a long press shows
        // them large instead.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .background(theme.color("section_header"))
        .overlay(alignment: .bottom) { Hairline() }
    }

    @ViewBuilder
    private var names: some View {
        let label = HStack(spacing: 8) {
            if let program, !opened { PartIcon(program: program) }
            HeaderNames(spacing: 10) {
                Text(opened ? detail ?? title : title)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(theme.color("foreground"))
                    .lineLimit(1)
                Text(opened ? "" : detail ?? "")
                    .font(.subheadline)
                    .foregroundStyle(theme.color("muted"))
                    .lineLimit(1)
            }
        }
        .offset(x: offset)
        .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
        .contentShape(Rectangle())
        .clipped()
        .accessibilityShowsLargeContentViewer { Text([title, detail].compactMap { $0 }.joined(separator: ", ")) }
        if let renaming {
            HStack(spacing: 8) {
                if let program, !opened { PartIcon(program: program) }
                RenameField(lifecycle: renaming, font: .body.weight(.semibold))
            }
            .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
        } else if let isOpen, let swipe {
            Button { isOpen.wrappedValue.toggle() } label: { label }
                .buttonStyle(.plain)
                .gesture(swipe)
                .accessibilityLabel(spoken)
                .accessibilityHint(opened ? "Closes the branch" : "Shows the branch")
                .accessibilityAction(named: "Next part") { swipe.step(1) }
                .accessibilityAction(named: "Previous part") { swipe.step(-1) }
                .accessibilityIdentifier("branch-title")
        } else {
            label
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(spoken)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("branch-title")
        }
    }

    private func icon(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.body.weight(.medium))
            .foregroundStyle(theme.color("muted"))
            .frame(width: 48, height: 48)
            .contentShape(Rectangle())
    }
}

/// Two names side by side in a row that is too short for both: the first keeps up to about half of the room, or more when the second does
/// not need its half.
struct HeaderNames: Layout {
    let spacing: CGFloat

    static func widths(first: CGFloat, second: CGFloat, room: CGFloat, spacing: CGFloat) -> (CGFloat, CGFloat) {
        guard second > 0 else { return (min(first, room), 0) }
        let shared = max(0, room - spacing)
        let one = min(first, max(shared * 0.55, shared - second))
        return (one, min(second, shared - one))
    }

    private func widths(_ subviews: Subviews, room: CGFloat?) -> (CGFloat, CGFloat) {
        let ideal = subviews.map { $0.sizeThatFits(.unspecified).width }
        guard ideal.count == 2 else { return (ideal.first ?? 0, 0) }
        return Self.widths(first: ideal[0], second: ideal[1], room: room ?? .infinity, spacing: spacing)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let (one, two) = widths(subviews, room: proposal.width)
        let height = subviews.map { $0.sizeThatFits(.unspecified).height }.max() ?? 0
        return CGSize(width: one + (two > 0 ? spacing + two : 0), height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count == 2 else { return }
        let (one, two) = widths(subviews, room: bounds.width)
        // On one baseline: the session's name is set smaller than the part's.
        let baselines = subviews.map { $0.dimensions(in: .unspecified)[VerticalAlignment.firstTextBaseline] }
        let base = baselines.max() ?? 0
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.minY + base - baselines[0]), proposal: ProposedViewSize(width: one, height: nil))
        subviews[1].place(at: CGPoint(x: bounds.minX + one + spacing, y: bounds.minY + base - baselines[1]), proposal: ProposedViewSize(width: two, height: nil))
    }
}

/// The sideways swipe on the header's names. It is a UIKit pan because it has to win over the system's swipe back, which on iOS 26 starts
/// anywhere on the screen.
struct HeaderSwipe: UIGestureRecognizerRepresentable {
    let moved: (CGFloat) -> Void
    let ended: (CGFloat) -> Void
    let step: (Int) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.delegate = context.coordinator
        return pan
    }

    func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context: Context) {
        let x = pan.translation(in: pan.view).x
        switch pan.state {
        case .began, .changed: moved(x)
        // Where the finger would have come to rest, so a short flick counts too.
        case .ended: ended(x + pan.velocity(in: pan.view).x * 0.15)
        case .cancelled, .failed: ended(0)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return true }
            let velocity = pan.velocity(in: pan.view)
            return abs(velocity.x) > abs(velocity.y)
        }

        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
            other is UIPanGestureRecognizer
        }
    }
}

/// The open branch under the header: the session's parts as in the tree, then where it runs.
struct BranchPanel: View {
    @Environment(\.theme) private var theme
    @ScaledMetric(relativeTo: .body) private var rowHeight: CGFloat = 44
    let session: Session
    let parts: [TreePart]
    let shown: String?
    let machine: String
    /// Its repository or workspace.
    let place: String
    let lifecycle: SessionLifecycle
    let choose: (String) -> Void

    /// More parts than this scroll inside the branch.
    static let rowLimit = 9

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !parts.isEmpty {
                ScrollView {
                    VStack(spacing: 0) {
                        ForEach(Array(parts.enumerated()), id: \.element.id) { index, part in
                            let target = ActionRow.part(session: session.id, part: part.id)
                            TreeButton(row: target, lifecycle: lifecycle, spoken: part.spoken(position: index + 1, of: parts.count, session: session.name),
                                       identifier: "branch-part-\(part.name)", isSelected: part.id == shown) { choose(part.id) } label: {
                                PartRow(part: part, isLast: index == parts.count - 1, isSelected: part.id == shown, row: target, lifecycle: lifecycle)
                            }
                            .contextMenu { PartActionButtons(session: session, part: part, lifecycle: lifecycle) }
                        }
                    }
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { contentHeight = $0 }
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(maxHeight: min(contentHeight, max(44, rowHeight) * CGFloat(Self.rowLimit)))
                Hairline()
            }
            if takesNewPart(session: session) {
                AddPartButton(session: session, lifecycle: lifecycle)
                    .labelStyle(BranchAddLabel())
                    .buttonStyle(TreeRowStyle())
                Hairline()
            }
            VStack(alignment: .leading, spacing: 4) {
                Text([machine, place].filter { !$0.isEmpty }.joined(separator: " / "))
                if let branch = session.branch, !branch.isEmpty {
                    Label(branch, systemImage: "arrow.triangle.branch")
                }
                if let pr = session.pr { Label(pr.summary, systemImage: "arrow.triangle.pull") }
            }
            .font(.footnote)
            .foregroundStyle(theme.color("muted"))
            .lineLimit(1)
            .padding(.horizontal, 44)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .layoutPriority(1)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("branch-place")
        }
        .background(theme.color("section_header"))
        .overlay(alignment: .bottom) { Hairline() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("branch")
    }

    @State private var contentHeight: CGFloat = 0
}

/// The row under the parts: its icon stands in the column of theirs.
private struct BranchAddLabel: LabelStyle {
    @Environment(\.theme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 10) {
            RowIcon(name: "plus")
            configuration.title.font(.callout).foregroundStyle(theme.color("foreground"))
            Spacer(minLength: 0)
        }
        .padding(.leading, TreeInset.edge + 28)
        .padding(.trailing, TreeInset.edge)
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .contentShape(Rectangle())
    }
}

extension PullRequest {
    /// `#412 open, CI passing`.
    var summary: String {
        let word = StatusTable.pr[draft && state == "open" ? "draft" : state]?.label?.lowercased()
        let checks = checks.flatMap { StatusTable.ci[$0]?.label }
        return ["#\(number)" + (word.map { " \($0)" } ?? ""), checks].compactMap { $0 }.joined(separator: ", ")
    }
}
