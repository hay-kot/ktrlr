import KtrlrCore
import SwiftUI

extension ChartCard {
    static func of(_ data: String, zone: TimeZone = .current) -> ChartCard? {
        let asOf = chartAsOf(data: data).map { Date(timeIntervalSince1970: Double($0)) } ?? Date()
        return chartCard(data: data, offsetSecs: Int64(zone.secondsFromGMT(for: asOf)))
    }

    /// What a chart says without its drawing: its figures, or where each series ends.
    var spoken: String {
        (figures.map { "\($0.name), \($0.value)" } + series.map { "\($0.name), last \($0.last)" }).joined(separator: ". ")
    }
}

/// The chart of a card. The core lays it out for the width it has here; this paints what comes back.
struct ChartCardView: View {
    @Environment(\.theme) private var theme
    @Environment(\.openURL) private var openURL
    @ScaledMetric(relativeTo: .caption2) private var font: CGFloat = 11
    let data: String
    /// The lower chart of a feed's column. Its links are on the opened card.
    let compact: Bool
    @State private var width: CGFloat = 0

    private var offset: Int64 { Int64(TimeZone.current.secondsFromGMT()) }

    var body: some View {
        if let card = ChartCard.of(data) {
            VStack(alignment: .leading, spacing: 8) {
                heading(card)
                if card.figures.isEmpty {
                    plot(card)
                    if card.hasLegend { legend(card) }
                } else {
                    figures(card.figures)
                }
                if !compact { links(card.links) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        } else {
            Text("The chart cannot be drawn").font(.footnote).foregroundStyle(theme.color("muted"))
        }
    }

    private func heading(_ card: ChartCard) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(card.title).font(.footnote.weight(.semibold)).foregroundStyle(theme.color("foreground")).lineLimit(2)
            Spacer(minLength: 0)
            if let asOf = card.asOf { Text(asOf).font(.caption).foregroundStyle(theme.color("muted")).fixedSize() }
        }
        .accessibilityElement(children: .combine)
    }

    private func plot(_ card: ChartCard) -> some View {
        // Labels stop growing here: past it they would leave no room for the plot.
        let font = min(font, 18)
        let digit = ("0" as NSString).size(withAttributes: [.font: UIFont.monospacedDigitSystemFont(ofSize: font, weight: .regular)]).width
        // The height does not depend on the width, so the room is right before the width is known.
        let plot = chartPlot(data: data, width: Float(width > 0 ? width : 340), compact: compact, text: ChartType(font: Float(font), digit: Float(digit)), offsetSecs: offset)
        return Canvas { context, _ in
            if width > 0, let plot { ChartPainter(plot: plot, font: font, theme: theme).paint(in: context) }
        }
        .frame(height: CGFloat(plot?.height ?? 0))
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isImage)
        .accessibilityLabel("Chart, \(card.title)")
        .accessibilityValue(card.spoken)
        .accessibilityIdentifier("chart")
    }

    private func legend(_ card: ChartCard) -> some View {
        WrapLayout(spacing: 12, lineSpacing: 4) {
            ForEach(Array(card.series.enumerated()), id: \.offset) { index, series in
                HStack(spacing: 5) {
                    RoundedRectangle(cornerRadius: 2).fill(theme.color("chart_\(index + 1)")).frame(width: 8, height: 8)
                    Text(series.name).lineLimit(1)
                }
            }
            if card.folded > 0 { Text("\(card.folded) more series") }
        }
        .font(.caption)
        .foregroundStyle(theme.color("muted"))
        .accessibilityHidden(true)
    }

    private func figures(_ figures: [ChartFigure]) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 130), spacing: 8)], alignment: .leading, spacing: 8) {
            ForEach(Array(figures.enumerated()), id: \.offset) { _, figure in
                VStack(alignment: .leading, spacing: 4) {
                    Text(figure.name).font(.caption).foregroundStyle(theme.color("muted")).lineLimit(1)
                    Text(figure.value).font(.title3.weight(.semibold)).monospacedDigit().foregroundStyle(theme.color("foreground")).lineLimit(1).minimumScaleFactor(0.6)
                    course(figure.course).frame(height: 24)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .accessibilityElement(children: .combine)
            }
        }
    }

    private func course(_ points: [ChartPoint]) -> some View {
        Canvas { context, size in
            // Room for the dot at the end.
            let inner = CGRect(x: 0, y: 3, width: size.width - 3, height: size.height - 6)
            let places = points.map { CGPoint(x: inner.minX + CGFloat($0.x) * inner.width, y: inner.minY + CGFloat($0.y) * inner.height) }
            guard let last = places.last else { return }
            context.stroke(Path { $0.addLines(places) }, with: .color(theme.color("dim")), lineWidth: 1.5)
            context.fill(Path(ellipseIn: CGRect(x: last.x - 2.5, y: last.y - 2.5, width: 5, height: 5)), with: .color(theme.color("accent")))
        }
        .accessibilityHidden(true)
    }

    @ViewBuilder
    private func links(_ links: [ChartLink]) -> some View {
        ForEach(Array(links.enumerated()), id: \.offset) { _, link in
            if let url = URL(written: link.url) {
                Button { openURL(url) } label: {
                    Label(link.label, systemImage: "arrow.up.right").font(.subheadline).foregroundStyle(theme.color("accent")).frame(minHeight: 44)
                }
                .buttonStyle(.plain)
            }
        }
    }
}

/// Paints a plot the core laid out: the grid, then the data, then the limits over it, then the words.
private struct ChartPainter {
    let plot: ChartPlot
    let font: CGFloat
    let theme: Theme

    func paint(in context: GraphicsContext) {
        rules(.grid, token: "chart_grid", in: context)
        for stroke in plot.strokes { fill(under: stroke, in: context) }
        for stroke in plot.strokes { draw(stroke, in: context) }
        for bar in plot.bars { draw(bar, in: context) }
        rules(.threshold, token: "chart_threshold", in: context)
        for label in plot.labels {
            let text = Text(label.text).font(.system(size: font)).monospacedDigit().foregroundStyle(theme.color("muted"))
            context.draw(text, at: CGPoint(x: CGFloat(label.x), y: CGFloat(label.y)), anchor: label.anchor.unit)
        }
    }

    private func color(_ series: UInt32) -> Color { theme.color("chart_\(series + 1)") }

    private func rules(_ kind: ChartRuleKind, token: String, in context: GraphicsContext) {
        for rule in plot.rules where rule.kind == kind {
            context.stroke(Path { $0.addLines([rule.from.place, rule.to.place]) }, with: .color(theme.color(token)), lineWidth: 1)
        }
    }

    private func fill(under stroke: ChartStroke, in context: GraphicsContext) {
        guard let floor = stroke.floor.map(CGFloat.init), let first = stroke.points.first, let last = stroke.points.last, stroke.points.count > 1 else { return }
        let area = Path { path in
            path.addLines([CGPoint(x: first.place.x, y: floor)] + stroke.points.map(\.place) + [CGPoint(x: last.place.x, y: floor)])
            path.closeSubpath()
        }
        context.fill(area, with: .color(color(stroke.series).opacity(0.14)))
    }

    private func draw(_ stroke: ChartStroke, in context: GraphicsContext) {
        let ink = GraphicsContext.Shading.color(color(stroke.series))
        context.stroke(Path { $0.addLines(stroke.points.map(\.place)) }, with: ink, style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round))
        guard stroke.dots else { return }
        for point in stroke.points {
            context.fill(Path(ellipseIn: CGRect(x: point.place.x - 2.5, y: point.place.y - 2.5, width: 5, height: 5)), with: ink)
        }
    }

    private func draw(_ bar: ChartBar, in context: GraphicsContext) {
        let radii = bar.radii.map { CGFloat($0) }
        let corners = RectangleCornerRadii(topLeading: radii[0], bottomLeading: radii[3], bottomTrailing: radii[2], topTrailing: radii[1])
        let place = CGRect(x: CGFloat(bar.x), y: CGFloat(bar.y), width: CGFloat(bar.width), height: CGFloat(bar.height))
        context.fill(UnevenRoundedRectangle(cornerRadii: corners).path(in: place), with: .color(color(bar.series)))
    }
}

private extension ChartPoint {
    var place: CGPoint { CGPoint(x: CGFloat(x), y: CGFloat(y)) }
}

private extension ChartAnchor {
    var unit: UnitPoint {
        switch self {
        case .leading: .leading
        case .center: .center
        case .trailing: .trailing
        }
    }
}
