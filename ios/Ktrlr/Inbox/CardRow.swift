import KtrlrCore
import SwiftUI

/// A card in the feed's column. It shows a card whole except for a long body, and keeps pull requests and issues to their facts.
struct CardRow: View {
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let card: Card

    private static let gutter: CGFloat = 24

    var body: some View {
        Button { nav.push(.card(card.id), over: 2) } label: {
            VStack(alignment: .leading, spacing: 8) {
                CardLead(card: card)
                Text(card.title)
                    .font(.body.weight(card.unread ? .semibold : .medium))
                    .foregroundStyle(theme.color("foreground"))
                    .fixedSize(horizontal: false, vertical: true)
                if let facts = card.facts { CardFactsLine(facts: facts) }
                if !card.highlights.isEmpty { CardHighlights(points: card.highlights) }
                if !card.excerpt.isEmpty {
                    MarkdownText(text: card.excerpt)
                        .font(.subheadline)
                        .foregroundStyle(theme.color("prose"))
                }
                if card.hasMore { Text("More").font(.footnote).foregroundStyle(theme.color("muted")) }
                if let chart = card.chart { ChartCardView(data: chart, compact: true).padding(.top, 4) }
                if let box = card.picture { CardPicture(card: card, box: box).padding(.top, 4) }
            }
            .multilineTextAlignment(.leading)
            // The list offers a row a set height, and the stack then takes lines from the text while CardLead could still shrink.
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, 14)
            .padding(.leading, Self.gutter)
            .padding(.trailing, TreeInset.edge)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(alignment: .topLeading) {
                if card.unread {
                    Circle().fill(theme.color("accent")).frame(width: 8, height: 8).padding(.leading, 8).padding(.top, 22)
                }
            }
            .overlay(alignment: .bottom) { Hairline() }
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel(card.spoken)
        .accessibilityValue(Text(card.date, format: .relative(presentation: .named)))
        .accessibilityIdentifier("card-\(card.kind)")
    }
}
