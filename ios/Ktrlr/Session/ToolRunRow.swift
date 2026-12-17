import KtrlrCore
import SwiftUI

/// Neighbouring tool calls and thoughts as one line: what they did, how long they took and how many failed (the core's words). A tap
/// opens it into its calls.
struct ToolRunRow<Calls: View>: View {
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize
    let run: ChatRun
    let open: Bool
    /// The run goes on after the turn (subagents in the background). While a turn runs, the live line is what moves.
    let outlivesTurn: Bool
    let toggle: () -> Void
    @ViewBuilder let calls: Calls

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button(action: toggle) {
                HStack(spacing: 8) {
                    FoldChevron(open: open)
                    if outlivesTurn && reduceMotion { ProgressView().controlSize(.mini) }
                    Text(run.text)
                        .lineLimit(textSize.isAccessibilitySize ? 3 : 1)
                        .multilineTextAlignment(.leading)
                        .runningLight(outlivesTurn, rest: "muted")
                        .layoutPriority(1)
                    if run.failed > 0 {
                        Text("\(run.failed) failed").foregroundStyle(theme.color("danger")).lineLimit(1).layoutPriority(2)
                    }
                    Spacer(minLength: 0)
                }
                .font(.footnote)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(run.failed > 0 ? "\(run.text), \(run.failed) failed" : run.text)
            .accessibilityHint(open ? "Closes the tool calls" : "Opens the tool calls")
            .accessibilityAddTraits(.isButton)
            .accessibilityIdentifier("chat-run-\(run.id)")
            if open {
                calls.padding(.leading, 18)
            }
        }
    }
}

/// The mark at the start of a line that folds.
struct FoldChevron: View {
    @Environment(\.theme) private var theme
    let open: Bool
    @ScaledMetric(relativeTo: .caption2) private var width: CGFloat = 10

    var body: some View {
        Image(systemName: "chevron.right")
            .font(.caption2.weight(.semibold))
            .foregroundStyle(theme.color("dim"))
            .rotationEffect(.degrees(open ? 90 : 0))
            .frame(width: width)
    }
}
