import KtrlrCore
import SwiftUI

/// A card in the feed's list. A full one is read there: its text, chart and picture, with a very long note cut until Show all. A short one
/// has its title and two lines, or the question it holds, which is answered in both. Pull requests and issues keep to their facts.
struct CardRow: View {
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let card: Card
    var isShort = false
    /// Whether a very long note shows all of it.
    var isWhole = false
    var toggleWhole: () -> Void = {}

    private var hasQuestion: Bool { card.kind == "question" }
    private var showAll: String? { isShort ? nil : card.showAll.map { isWhole ? "Show less" : $0 } }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { nav.push(.card(card.id), over: 2) } label: {
                VStack(alignment: .leading, spacing: 8) {
                    VStack(alignment: .leading, spacing: 2) {
                        CardLead(card: card, dot: true)
                        Text(card.title)
                            .font(.body.weight(card.wasUnread ? .semibold : .medium))
                            .foregroundStyle(theme.color("foreground"))
                            .lineLimit(isShort ? 2 : nil)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if let facts = card.facts { CardFactsLine(facts: facts) }
                    if !isShort { full } else if card.ask == nil { short }
                }
                .multilineTextAlignment(.leading)
                // The list offers a row a set height, and the stack then takes lines from the text while CardLead could still shrink.
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 12)
                .padding(.bottom, showAll == nil && !hasQuestion ? 14 : 6)
                .padding(.horizontal, TreeInset.edge)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(TreeRowStyle())
            .accessibilityElement(children: .ignore)
            .accessibilityAddTraits(.isButton)
            .accessibilityLabel(card.spoken(isShort: isShort, isWhole: isWhole))
            .accessibilityValue(Text(card.date, format: .relative(presentation: .named)))
            .accessibilityIdentifier("card-\(card.kind)")
            // Outside the row's button, which opens the card.
            if hasQuestion { CardQuestion(card: card).padding(.horizontal, TreeInset.edge).padding(.bottom, 14) }
            if let showAll {
                Button(showAll, action: toggleWhole)
                    .buttonStyle(QuietButtonStyle())
                    .padding(.horizontal, TreeInset.edge)
                    .padding(.bottom, 8)
                    .accessibilityIdentifier("card-show-all")
            }
        }
        .overlay(alignment: .bottom) { Hairline() }
    }

    @ViewBuilder
    private var short: some View {
        if !card.short.isEmpty {
            Text(card.short)
                .font(.subheadline)
                .foregroundStyle(theme.color("prose"))
                .lineLimit(2)
        }
    }

    @ViewBuilder
    private var full: some View {
        if !card.highlights.isEmpty { CardHighlights(points: card.highlights) }
        if !card.excerpt.isEmpty {
            MarkdownText(text: isWhole ? card.body : card.excerpt)
                .font(.subheadline)
                .foregroundStyle(theme.color("prose"))
        }
        if let chart = card.chart { ChartCardView(data: chart, compact: true).padding(.top, 4) }
        if let box = card.listPicture { CardPicture(card: card, box: box).padding(.top, 4) }
    }
}

/// A small button inside a list: a border and a fill of its own, so it reads as one, on a target of 44 points.
struct QuietButtonStyle: ButtonStyle {
    @Environment(\.theme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        configuration.label
            .font(.footnote.weight(.semibold))
            .foregroundStyle(theme.color("foreground"))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background(theme.color("foreground").opacity(configuration.isPressed ? 0.16 : 0.06), in: shape)
            .overlay { shape.strokeBorder(theme.color("foreground").opacity(0.18)) }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
    }
}
