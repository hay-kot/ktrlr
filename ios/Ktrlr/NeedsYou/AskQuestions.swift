import KtrlrCore
import SwiftUI

/// What the person gave to an ask and did not send yet. The store keeps it by ask, so it is the same on every screen that shows the ask
/// and is still there when a list drops the row or the hub refuses the answer.
struct AskDraft: Equatable {
    enum Beside { case nothing, note, reply }

    /// The question on the card, for an ask of several.
    var step = 0
    /// By the question's id. A question that was skipped has none.
    var given: [String: AnswerDraft] = [:]
    /// Which field for words is open. Only the open one is sent.
    var beside = Beside.nothing
    var note = ""
    var reply = ""

    /// Nil while no question has an answer.
    func answer(to ask: Ask) -> Answer? {
        let picks = ask.questions.compactMap { question in
            given[question.id].map { AskPicks(question: question.id, picks: $0.picks, text: $0.text) }
        }
        return askAnswer(ask: ask, picks: picks, note: beside == .note ? note : nil)
    }

    /// Nothing answers while a reply is written, so a tap beside its field cannot send an option in its place.
    var isReplying: Bool { beside == .reply }

    func shownStep(of ask: Ask) -> Int { min(step, ask.questions.count - 1) }
    func isLast(of ask: Ask) -> Bool { shownStep(of: ask) == ask.questions.count - 1 }

    /// An ask without any answer is a reply or a decline, so the last question cannot be skipped when the others were.
    func canSkip(_ question: AskQuestion, of ask: Ask) -> Bool {
        guard isLast(of: ask) else { return true }
        var without = self
        without.given[question.id] = nil
        return without.answer(to: ask) != nil
    }

    /// Takes the answer to the question on the card, nil for a skipped one, and goes to the next. After the last one it returns what to send.
    mutating func take(_ answer: AnswerDraft?, for question: AskQuestion, of ask: Ask) -> Answer? {
        given[question.id] = answer
        guard isLast(of: ask) else {
            step = shownStep(of: ask) + 1
            return nil
        }
        return self.answer(to: ask)
    }
}

/// A `ktrl ask` that waits: what to know first, its questions one after the other, and the two ways to send words. A tap answers a
/// question, and the tap on the last one sends every answer in one call, with the note when its field is open. Reply sends words and
/// answers nothing.
struct AskQuestions: View {
    @Environment(\.theme) private var theme
    @Environment(\.openURL) private var openURL
    let ask: Ask
    @Binding var draft: AskDraft
    let enabled: Bool
    var font: Font = .body
    let idStem: String
    let send: (Answer) -> Void
    @FocusState private var focus: AskDraft.Beside?

    private var step: Int { draft.shownStep(of: ask) }
    private var isLast: Bool { draft.isLast(of: ask) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let body = ask.body {
                MarkdownText(text: body).font(.subheadline).foregroundStyle(theme.color("prose"))
            }
            ForEach(Array(ask.links.enumerated()), id: \.offset) { _, link in self.link(link) }
            if ask.questions.indices.contains(step) {
                Group { question(ask.questions[step]) }.disabled(draft.isReplying)
            }
            words
        }
    }

    @ViewBuilder
    private func link(_ link: AskLink) -> some View {
        if let url = link.url.flatMap(URL.init(written:)) {
            Button { openURL(url) } label: {
                Label(link.words, systemImage: "arrow.up.right").font(.subheadline).foregroundStyle(theme.color("accent")).lineLimit(1).frame(minHeight: 44)
            }
            .buttonStyle(.plain)
            .accessibilityHint("Opens it in the browser")
        } else {
            Label(link.words, systemImage: "doc").font(.subheadline).foregroundStyle(theme.color("muted")).lineLimit(1)
        }
    }

    @ViewBuilder
    private func question(_ question: AskQuestion) -> some View {
        if ask.questions.count > 1 {
            Text("Question \(step + 1) of \(ask.questions.count)")
                .font(.caption.weight(.semibold))
                .foregroundStyle(theme.color("muted"))
                .accessibilityIdentifier("\(idStem)-step")
        }
        QuestionWords(text: question.question, font: font)
        QuestionOptions(
            choices: question.options.map { QuestionChoice(label: $0.label, detail: $0.description, flag: $0.recommended) }, multi: question.multi, other: question.other, enabled: enabled,
            draft: draft.given[question.id], idStem: idStem, goesOn: !isLast,
            pick: { index in take(AnswerDraft(picks: [UInt32(index)], text: nil), for: question) },
            submit: { picks, text in take(AnswerDraft(picks: picks.map(UInt32.init), text: text), for: question) },
            keep: { draft.given[question.id] = $0 })
            .id(question.id)
        if ask.questions.count > 1 {
            HStack(spacing: 8) {
                if step > 0 {
                    Button("Back") { draft.step = step - 1 }
                        .accessibilityIdentifier("\(idStem)-back")
                }
                Button("Skip question") { take(nil, for: question) }
                    .disabled(!canSkip(question))
                    .opacity(canSkip(question) || draft.isReplying ? 1 : 0.5)
                    .accessibilityIdentifier("\(idStem)-skip")
            }
            .buttonStyle(QuietButtonStyle())
            .opacity(draft.isReplying ? 0.5 : 1)
        }
    }

    private func canSkip(_ question: AskQuestion) -> Bool {
        draft.canSkip(question, of: ask) && (enabled || !isLast)
    }

    private func take(_ answer: AnswerDraft?, for question: AskQuestion) {
        if let answer = draft.take(answer, for: question, of: ask) { send(answer) }
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button(draft.beside == .note ? "Remove note" : "Add a note") { toggle(.note) }
                .buttonStyle(QuietButtonStyle())
                .accessibilityIdentifier("\(idStem)-note")
            if draft.beside == .note {
                field("Goes with your answer", text: $draft.note, as: .note)
                    .keptAboveKeyboard(while: focus == .note)
            }
            Hairline()
            Button { toggle(.reply) } label: {
                HStack(spacing: 12) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Reply").font(.subheadline.weight(.semibold)).foregroundStyle(theme.color("foreground"))
                        Text("Send words back without an answer").font(.caption).foregroundStyle(theme.color("muted"))
                    }
                    Spacer(minLength: 8)
                    Image(systemName: draft.beside == .reply ? "chevron.down" : "chevron.right")
                        .font(.footnote.weight(.semibold)).foregroundStyle(theme.color("muted")).accessibilityHidden(true)
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("\(idStem)-reply")
            if draft.beside == .reply {
                let reply = askReply(ask: ask, text: draft.reply)
                VStack(alignment: .leading, spacing: 8) {
                    field("Your reply", text: $draft.reply, as: .reply)
                    Button("Send reply") { if let reply { send(reply) } }
                        .buttonStyle(QuietButtonStyle())
                        .disabled(!enabled || reply == nil)
                        .opacity(enabled && reply != nil ? 1 : 0.5)
                        .accessibilityIdentifier("\(idStem)-send-reply")
                }
                .keptAboveKeyboard(while: focus == .reply)
            }
        }
    }

    private func toggle(_ beside: AskDraft.Beside) {
        draft.beside = draft.beside == beside ? .nothing : beside
        focus = draft.beside == .nothing ? nil : draft.beside
    }

    private func field(_ prompt: String, text: Binding<String>, as beside: AskDraft.Beside) -> some View {
        TextField(prompt, text: text, axis: .vertical)
            .lineLimit(1...4)
            .focused($focus, equals: beside)
            .modifier(QuestionField())
            .accessibilityIdentifier("\(idStem)-\(beside == .note ? "note" : "reply")-text")
    }
}

/// How an ask ended, with nothing to press.
struct AskEnded: View {
    @Environment(\.theme) private var theme
    let end: AskEnd

    private var line: String {
        guard let atMs = end.atMs else { return end.line }
        return "\(end.line) \u{00b7} \(Date(timeIntervalSince1970: Double(atMs) / 1000).formatted(date: .abbreviated, time: .shortened))"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(end.questions.enumerated()), id: \.offset) { _, question in
                VStack(alignment: .leading, spacing: 2) {
                    PlainText(text: question.question).font(.subheadline).foregroundStyle(theme.color("muted"))
                    if let answer = question.answer { Text(answer).font(.body).foregroundStyle(theme.color("foreground")) }
                }
                .accessibilityElement(children: .combine)
            }
            if let words = end.words { Text(words).font(.subheadline).foregroundStyle(theme.color("foreground")) }
            Text(line).font(.footnote).foregroundStyle(theme.color("dim"))
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("ask-ended")
    }
}

/// The question of a feed's card. Only its own buttons answer: to read, open or archive the card sends nothing.
struct CardQuestion: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let card: Card

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let end = card.ask?.end {
                AskEnded(end: end)
            } else if let ask = card.ask {
                store.askQuestions(ask, idStem: "card-question-\(ask.id)")
                QuestionFailure(message: store.answerFailure(ask))
            } else {
                Text("This question is gone").font(.subheadline).foregroundStyle(theme.color("muted"))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("card-question")
    }
}
