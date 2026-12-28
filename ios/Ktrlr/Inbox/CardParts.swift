import KtrlrCore
import SwiftUI

/// The first line of a card: one icon and one label on the left (`ktrlr_card::lead_label`); Urgent, why it was archived, when,
/// and the unread dot on the right.
struct CardLead: View {
    @Environment(\.theme) private var theme
    @ScaledMetric(relativeTo: .footnote) private var iconSize: CGFloat = 14
    @ScaledMetric(relativeTo: .footnote) private var dotSize: CGFloat = 8
    let card: Card
    /// Whether the unread dot has a place: in the feed, not on the opened card. Its place stays when the card is read, so the times
    /// of read and unread cards line up.
    var dot = false

    var body: some View {
        // At the largest text sizes the marks alone can be wider than the screen.
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 7) {
                label.frame(maxWidth: .infinity, alignment: .leading)
                trailing
            }
            WrapLayout(spacing: 7, lineSpacing: 4) {
                label
                trailing
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.footnote)
        .foregroundStyle(theme.color("muted"))
        .frame(minHeight: 24)
    }

    private var label: some View {
        let mark = card.outcome
        return HStack(spacing: 5) {
            icon(mark.map { _ in card.level == "error" ? "exclamationmark.circle" : "checkmark" } ?? card.symbol, mark?.token ?? "dim")
            Text(card.lead)
                .fontWeight(card.leadSaysLevel ? .semibold : nil)
                .foregroundStyle(theme.color(card.leadSaysLevel ? mark?.token ?? "muted" : "muted"))
                .lineLimit(1)
        }
    }

    @ViewBuilder
    private var trailing: some View {
        if card.urgent { Chip(text: "Urgent", tone: "danger").fixedSize() }
        if let archived = card.archived { Chip(text: archived, tone: "outline").fixedSize() }
        // One mark, so a line that wraps never starts with a dot.
        HStack(spacing: 7) {
            Text(card.date, format: .relative(presentation: .numeric, unitsStyle: .narrow)).fixedSize()
            if dot {
                Circle()
                    .fill(card.unread ? theme.color("accent") : .clear)
                    .frame(width: dotSize, height: dotSize)
                    .accessibilityHidden(true)
            }
        }
    }

    private func icon(_ name: String, _ token: String) -> some View {
        Image(systemName: name)
            .resizable().scaledToFit()
            .fontWeight(.medium)
            .foregroundStyle(theme.color(token))
            .frame(width: iconSize, height: iconSize)
            .accessibilityHidden(true)
    }
}

extension Card {
    var date: Date { Date(timeIntervalSince1970: Double(atMs) / 1000) }

    /// The level's word and colour, for a card that says how something went.
    var outcome: StatusEntry? { StatusTable.level[level].flatMap { $0.label == nil ? nil : $0 } }

    /// The lead's label is the level's own word ("Done", "Problem"), so it takes the level's colour as the icon does.
    var leadSaysLevel: Bool { outcome != nil && outcome?.label == lead }

    var symbol: String {
        switch kind {
        case "pr": "arrow.triangle.pull"
        case "issue": "smallcircle.filled.circle"
        case "release": "tag"
        case "chart": "chart.xyaxis.line"
        case "image": "photo"
        case "question": "questionmark.bubble"
        default: "doc.text"
        }
    }

    private static func plain(_ markdown: String) -> String {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: markdown, options: options)).map { String($0.characters) } ?? markdown
    }

    /// A card of the feed in words. The body is in it as the feed shows it, without its Markdown marks.
    func spoken(isShort: Bool, isWhole: Bool = false) -> String {
        let facts = facts.map { [StatusTable.pr[$0.state]?.label, $0.place, StatusTable.ci[$0.ci]?.label, StatusTable.review[$0.review]?.label] } ?? []
        // The level is in the icon's shape and colour when the label is the kind's, so it is said here.
        let words = [unread ? "Unread" : nil, outcome?.label, urgent ? "Urgent" : nil, archived, title, leadSaysLevel ? nil : lead] + facts
        if isShort { return (words + [short]).compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ", ") }
        return (words + highlights + [Self.plain(isWhole ? body : excerpt)] + (chart.flatMap { ChartCard.of($0) }.map { [$0.title, $0.spoken] } ?? []) + [alt]).compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

/// The state, place, checks, review and size of a pull request or issue, on lines that wrap.
struct CardFactsLine: View {
    @Environment(\.theme) private var theme
    let facts: CardFacts

    var body: some View {
        WrapLayout(spacing: 12, lineSpacing: 6) {
            if !facts.state.isEmpty {
                let state = StatusTable.pr[facts.state]
                Chip(text: state?.label ?? facts.state, tone: state?.tone)
            }
            if !facts.place.isEmpty { Text(facts.place).font(.system(.footnote, design: .monospaced)) }
            if let ci = StatusTable.ci[facts.ci] { StatusFact(entry: ci) }
            if let review = StatusTable.review[facts.review] { StatusFact(entry: review) }
            if let added = facts.additions, let removed = facts.deletions {
                HStack(spacing: 4) {
                    Text("+\(added)").foregroundStyle(theme.color("git_added"))
                    Text("\u{2212}\(removed)").foregroundStyle(theme.color("git_removed"))
                }
                .font(.system(.footnote, design: .monospaced))
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("\(added) lines added, \(removed) removed")
            }
        }
        .font(.footnote)
        .foregroundStyle(theme.color("muted"))
    }
}

struct StatusFact: View {
    @Environment(\.theme) private var theme
    let entry: StatusEntry

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: entry.symbol).foregroundStyle(theme.color(entry.token)).accessibilityHidden(true)
            Text(entry.label ?? entry.word).lineLimit(1)
        }
    }
}

extension StatusEntry {
    /// The shape of a check's or a review's state.
    var symbol: String {
        switch word {
        case "passing", "approved": "checkmark.circle"
        case "failing", "changes_requested": "xmark.circle"
        case "pending", "review_required", "requested": "clock"
        case "commented": "text.bubble"
        default: "minus.circle"
        }
    }
}

struct CardBranchAndLabels: View {
    @Environment(\.theme) private var theme
    let facts: CardFacts

    var body: some View {
        if !facts.branch.isEmpty || !facts.labels.isEmpty {
            WrapLayout(spacing: 6, lineSpacing: 6) {
                if !facts.branch.isEmpty {
                    HStack(spacing: 4) {
                        Image(systemName: "arrow.triangle.branch").accessibilityHidden(true)
                        Text(facts.branch).font(.system(.footnote, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                    }
                    .font(.footnote)
                    .foregroundStyle(theme.color("muted"))
                }
                ForEach(facts.labels, id: \.self) { Chip(text: $0, tone: "outline") }
            }
        }
    }
}

struct CardHighlights: View {
    @Environment(\.theme) private var theme
    let points: [String]

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(Array(points.enumerated()), id: \.offset) { _, point in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text("\u{2022}").foregroundStyle(theme.color("dim")).accessibilityHidden(true)
                    Text(point).foregroundStyle(theme.color("prose"))
                }
            }
        }
        .font(.subheadline)
    }
}

/// The picture of an image card. Its room is there before the bytes are, so nothing moves when they come.
struct CardPicture: View {
    @Environment(HubStore.self) private var store
    @Environment(CardPictures.self) private var pictures
    @Environment(\.theme) private var theme
    let card: Card
    let box: Picture

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        Color.clear
            .aspectRatio(CGFloat(box.shape), contentMode: .fit)
            .frame(maxWidth: CGFloat(box.widest))
            .overlay {
                switch pictures.state(card) {
                case .loading: EmptyView()
                case .ready(let image): Image(uiImage: image).resizable().scaledToFit()
                case .failed: Text("The image is not available").font(.footnote).foregroundStyle(theme.color("muted"))
                }
            }
            .background(theme.color("raised"))
            .clipShape(shape)
            .overlay { shape.strokeBorder(theme.color("border")) }
            .accessibilityElement(children: .ignore)
            .accessibilityAddTraits(.isImage)
            .accessibilityLabel(card.alt.isEmpty ? "Image" : card.alt)
            .task(id: Wanted(digest: card.digest, isLive: store.isLive)) { await pictures.load(card, hub: store) }
    }

    /// A link that comes back tries a picture that failed again.
    private struct Wanted: Equatable {
        let digest: String
        let isLive: Bool
    }
}

/// Puts views next to each other and starts a new line where the next one does not fit. A view wider than a line gets the whole line.
struct WrapLayout: Layout {
    let spacing: CGFloat
    let lineSpacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let places = places(subviews, in: proposal.width ?? .infinity)
        return CGSize(width: places.map(\.maxX).max() ?? 0, height: places.map(\.maxY).max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (view, place) in zip(subviews, places(subviews, in: bounds.width)) {
            view.place(at: CGPoint(x: bounds.minX + place.minX, y: bounds.minY + place.minY), proposal: ProposedViewSize(place.size))
        }
    }

    private func places(_ subviews: Subviews, in width: CGFloat) -> [CGRect] {
        var places: [CGRect] = []
        var line: [CGSize] = []
        var top: CGFloat = 0
        func endLine() {
            let height = line.map(\.height).max() ?? 0
            var x: CGFloat = 0
            for size in line {
                places.append(CGRect(origin: CGPoint(x: x, y: top + (height - size.height) / 2), size: size))
                x += size.width + spacing
            }
            top += height + lineSpacing
            line = []
        }
        for view in subviews {
            var size = view.sizeThatFits(.unspecified)
            if size.width > width { size = view.sizeThatFits(ProposedViewSize(width: width, height: nil)) }
            let used = line.reduce(0) { $0 + $1.width + spacing }
            if !line.isEmpty, used + size.width > width { endLine() }
            line.append(size)
        }
        endLine()
        return places
    }
}
