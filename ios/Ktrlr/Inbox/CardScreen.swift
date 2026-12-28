import KtrlrCore
import SwiftUI

/// An opened card: the whole text, the chart or picture at full size, who reviews a pull request and what checks it, its link and its
/// updates.
struct CardScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(FeedActions.self) private var actions
    @Environment(\.openURL) private var openURL
    @Environment(\.theme) private var theme
    let id: String
    @State private var model = CardModel()

    var body: some View {
        VStack(spacing: 0) {
            PageHeader(title: model.view.card.map(\.kindName) ?? "Card") {
                PageMark()
                if let card = model.view.card {
                    if let url = card.url.flatMap(URL.init(written:)) {
                        button("Open in browser", symbol: "safari", identifier: "card-open-link") { openURL(url) }
                    }
                    button(card.archived == nil ? "Archive" : "Bring back", symbol: card.archived == nil ? "archivebox" : "tray.and.arrow.up", identifier: "card-archive") {
                        actions.archive(card, hub: store)
                    }
                }
            }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .overlay(alignment: .bottom) { ConnectionStrip() }
        .navigationTitle(model.view.card?.title ?? "Card")
        .noNavigationBar()
        .task { await model.open(id, hub: store) }
    }

    private func button(_ label: String, symbol: String, identifier: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { HeaderIcon(symbol: symbol) }
            .buttonStyle(.plain)
            .accessibilityLabel(label)
            .accessibilityIdentifier(identifier)
    }

    @ViewBuilder
    private var content: some View {
        if let card = model.view.card {
            ScrollView { CardDetail(card: card, view: model.view) }
                .contentMargins(.bottom, ConnectionStrip.height + 16, for: .scrollContent)
                .refreshable { if store.isLive { await model.reload() } else { store.wake() } }
                .accessibilityIdentifier("card-detail")
        } else if let problem = model.view.problem {
            ContentUnavailableView {
                Label("Couldn't read the card", systemImage: "doc.text")
            } description: {
                Text(problem)
            } actions: {
                Button("Try again") { Task { await model.reload() } }
            }
        } else {
            ProgressView("Reading the card...")
        }
    }
}

struct CardDetail: View {
    @Environment(\.theme) private var theme
    let card: Card
    let view: CardView

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            CardLead(card: card)
            Text(card.title)
                .font(.title3.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .textSelection(.enabled)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("card-title")
            if let facts = card.facts {
                CardFactsLine(facts: facts)
                CardBranchAndLabels(facts: facts)
            }
            if card.kind == "question" { CardQuestion(card: card) }
            if !card.highlights.isEmpty { CardHighlights(points: card.highlights) }
            if !card.body.isEmpty {
                MarkdownText(text: card.body)
                    .font(.subheadline)
                    .foregroundStyle(theme.color("prose"))
            }
            if let chart = card.chart { ChartCardView(data: chart, compact: false) }
            if let box = card.picture {
                CardPicture(card: card, box: box)
                if !card.alt.isEmpty { Text(card.alt).font(.footnote).foregroundStyle(theme.color("muted")) }
            }
            if card.kind == "pr" { CardPullSections(pull: view.pull, problem: view.pullProblem) }
            updates
            if let problem = view.problem {
                Text("Couldn't read what is new. \(problem)").font(.footnote).foregroundStyle(theme.color("muted"))
            }
        }
        .padding(TreeInset.edge)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var updates: some View {
        CardSection(title: "Updates") {
            if view.updates.isEmpty {
                Text(view.isLoaded ? "No updates" : "Not read yet").font(.subheadline).foregroundStyle(theme.color("muted"))
            }
            ForEach(Array(view.updates.enumerated()), id: \.offset) { _, update in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(update.summary)
                        .font(.subheadline)
                        .foregroundStyle(theme.color(update.isStrong ? "foreground" : "muted"))
                        .fixedSize(horizontal: false, vertical: true)
                    if let marker = update.marker { Chip(text: marker, tone: "outline") }
                    Spacer(minLength: 8)
                    Text(Date(timeIntervalSince1970: Double(update.atMs) / 1000), format: .relative(presentation: .numeric, unitsStyle: .narrow))
                        .font(.footnote)
                        .foregroundStyle(theme.color("muted"))
                }
                .accessibilityElement(children: .combine)
            }
        }
        .accessibilityIdentifier("card-updates")
    }
}

private struct CardSection<Content: View>: View {
    @Environment(\.theme) private var theme
    let title: String
    var detail = ""
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(title).font(.footnote.weight(.semibold)).foregroundStyle(theme.color("muted")).accessibilityAddTraits(.isHeader)
                Text(detail).font(.footnote).foregroundStyle(theme.color("dim"))
            }
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, 8)
    }
}

/// Reviewers and checks. Both headings are there while GitHub answers, so what is under them moves once.
private struct CardPullSections: View {
    @Environment(\.openURL) private var openURL
    @Environment(\.theme) private var theme
    let pull: CardPull?
    let problem: String?

    var body: some View {
        CardSection(title: "Reviewers") {
            if let pull {
                if pull.reviewers.isEmpty { note("No reviewers") }
                ForEach(Array(pull.reviewers.enumerated()), id: \.offset) { _, reviewer in
                    HStack(spacing: 8) {
                        Text(reviewer.login).font(.subheadline).foregroundStyle(theme.color("foreground")).lineLimit(1)
                        Spacer(minLength: 8)
                        if let review = StatusTable.review[reviewer.review] { Chip(text: review.label ?? review.word, tone: review.tone) }
                    }
                    .accessibilityElement(children: .combine)
                }
            } else {
                note(problem ?? "Asking GitHub...")
            }
        }
        // A failed answer shows under Reviewers. Saying it twice adds nothing.
        CardSection(title: "Checks", detail: pull.map { Self.summary($0.checks) } ?? "") {
            if let pull {
                if pull.checks.isEmpty { note("No checks") }
                VStack(spacing: 0) {
                    ForEach(Array(pull.checks.enumerated()), id: \.offset) { _, check in row(check) }
                }
            }
        }
    }

    private func note(_ words: String) -> some View {
        Text(words).font(.subheadline).foregroundStyle(theme.color("muted"))
    }

    @ViewBuilder
    private func row(_ check: CardCheck) -> some View {
        let state = StatusTable.check[check.state]
        let label = HStack(spacing: 8) {
            if let state { Image(systemName: state.symbol).foregroundStyle(theme.color(state.token)).accessibilityHidden(true) }
            Text(check.name).foregroundStyle(theme.color("foreground")).lineLimit(1)
            Spacer(minLength: 8)
            Text(state?.label ?? check.state).font(.footnote).foregroundStyle(theme.color("muted"))
            if check.url != nil {
                Image(systemName: "arrow.up.right").font(.caption.weight(.semibold)).foregroundStyle(theme.color("dim")).accessibilityHidden(true)
            }
        }
        .font(.subheadline)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        if let url = check.url.flatMap(URL.init(written:)) {
            Button { openURL(url) } label: { label }.buttonStyle(.plain).accessibilityHint("Opens it in the browser")
        } else {
            label
        }
    }

    /// "1 failing, 2 passing", as the desktop counts them.
    static func summary(_ checks: [CardCheck]) -> String {
        ["failing", "pending", "passing", "skipped"].compactMap { state in
            let count = checks.filter { $0.state == state }.count
            return count > 0 ? "\(count) \(state)" : nil
        }.joined(separator: ", ")
    }
}

extension Card {
    var kindName: String {
        switch kind {
        case "pr": "Pull request"
        case "issue": "Issue"
        case "release": "Release"
        case "chart": "Chart"
        case "image": "Image"
        case "question": "Question"
        default: "Note"
        }
    }
}
