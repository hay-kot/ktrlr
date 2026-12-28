import KtrlrCore
import SwiftUI

/// The one row over the tree and every page that is not a chat or a terminal, in the fill and with the hairline of `BranchHeader`: what
/// leads (the sidebar button or back), the title, and what trails (the mark and the plus).
struct PageHeader<Lead: View, Trailing: View>: View {
    @Environment(\.theme) private var theme
    let title: String
    /// An action only VoiceOver offers, on the title.
    var titleAction: (name: String, run: () -> Void)?
    @ViewBuilder let lead: Lead
    @ViewBuilder let trailing: Trailing

    var body: some View {
        HStack(spacing: 0) {
            lead
            Text(title)
                .font(.body.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .lineLimit(1)
                .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
                .accessibilityShowsLargeContentViewer()
                .modifier(TitleAction(action: titleAction))
            trailing
        }
        .frame(minHeight: 48)
        // A row of buttons and a title cannot grow with the text. As in the system's own bars, a long press shows the title large instead.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .background(theme.color("section_header"), ignoresSafeAreaEdges: .top)
        .overlay(alignment: .bottom) { Hairline() }
        .keepsBannerBelow()
    }
}

extension PageHeader where Lead == BackButton {
    init(title: String, @ViewBuilder trailing: () -> Trailing) {
        self.init(title: title, lead: { BackButton() }, trailing: trailing)
    }
}

private struct TitleAction: ViewModifier {
    let action: (name: String, run: () -> Void)?

    func body(content: Content) -> some View {
        if let action {
            content.accessibilityAction(named: action.name, action.run)
        } else {
            content
        }
    }
}

/// An icon of the header, a 48 pt target in the quiet tone.
struct HeaderIcon: View {
    @Environment(\.theme) private var theme
    let symbol: String

    var body: some View {
        Image(systemName: symbol)
            .font(.body.weight(.medium))
            .foregroundStyle(theme.color("muted"))
            .frame(width: 48, height: 48)
            .contentShape(Rectangle())
    }
}

struct BackButton: View {
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Button { dismiss() } label: { HeaderIcon(symbol: "chevron.left") }
            .buttonStyle(.plain)
            .accessibilityLabel("Back")
            .accessibilityIdentifier("page-back")
    }
}

/// The amber mark with the number of questions that wait outside the page. A row that is tight keeps its room (`keepsRoom`) so the names
/// beside it do not move when a question comes or goes; elsewhere the mark is absent while nothing waits.
struct WaitingMark: View {
    @Environment(\.theme) private var theme
    let count: Int
    var keepsRoom = false
    var identifier = "waiting"
    let action: () -> Void

    var body: some View {
        if count > 0 || keepsRoom {
            Button(action: action) {
                HStack(spacing: 2) {
                    AskMark()
                    Text("\(count)")
                        .font(.footnote.weight(.semibold))
                        .monospacedDigit()
                        .foregroundStyle(theme.color(StatusTable.agent["blocked"]?.token ?? "unknown"))
                }
                .frame(minWidth: 48, minHeight: 48)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .opacity(count == 0 ? 0 : 1)
            .disabled(count == 0)
            .accessibilityHidden(count == 0)
            .accessibilityLabel(count == 1 ? "1 needs you" : "\(count) need you")
            .accessibilityHint(count == 1 ? "Opens it" : "Shows all that need you")
            .accessibilityIdentifier(identifier)
        }
    }
}

/// The mark of a page that shows no question: every one that waits counts, and a tap goes to it.
struct PageMark: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav

    var body: some View {
        let rule = WaitingRule(items: store.needsYou)
        WaitingMark(count: rule.count) { nav.follow(rule.target) }
    }
}
