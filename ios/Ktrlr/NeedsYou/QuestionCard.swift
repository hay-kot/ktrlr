import KtrlrCore
import SwiftUI

/// One option of a question, as the shared card draws it.
struct QuestionChoice: Equatable {
    let label: String
    let detail: String?
    /// False for an option the phone cannot send (a terminal menu the screen did not show).
    var enabled = true
    /// Its checkbox is on already, in the terminal.
    var picked = false
    /// The flag of a `ktrl ask`. Nil for the other sources: an agent's own question tool has only a mark at the label's end.
    var flag: Bool?

    private static let mark = " (Recommended)"

    private var isMarked: Bool { flag == nil && label.hasSuffix(Self.mark) }
    var isRecommended: Bool { flag ?? isMarked }
    /// The answer goes back with the label as it came, also when the mark is not shown.
    var words: String { isMarked ? String(label.dropLast(Self.mark.count)) : label }
}

/// Who asks: the status mark, the session's name, the ask's own tag as a small chip, then where and when. Used by the Needs you
/// row, the banner and the session dock, so a question reads the same everywhere.
struct QuestionHeader: View {
    @Environment(\.theme) private var theme
    let title: String
    var tag: String?
    var place: String?
    var atMs: Int64 = 0

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            StatusMark(entry: StatusTable.agentEntry("blocked"), size: 14)
            Text(title)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .lineLimit(1)
            if let tag, !tag.isEmpty {
                Text(tag)
                    .font(.caption2.weight(.semibold))
                    .textCase(.uppercase)
                    .foregroundStyle(theme.color("chip_foreground"))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(theme.color("chip"), in: Capsule())
                    .lineLimit(1)
                    .accessibilityIdentifier("question-tag")
            }
            if let place, !place.isEmpty {
                Text(place)
                    .font(.caption)
                    .foregroundStyle(theme.color("muted"))
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            if atMs > 0 {
                Text(Date(timeIntervalSince1970: Double(atMs) / 1000), format: .relative(presentation: .numeric, unitsStyle: .narrow))
                    .font(.caption2)
                    .foregroundStyle(theme.color("muted"))
            }
        }
    }
}

/// The options of a question as a list, one row each over the whole width, with a border and a fill of its own so it reads as a button:
/// the label, Recommended in words, the description, and a chevron (or a checkbox when several may be picked). One tap on a row
/// answers. The last row, Answer in your own words, opens a text field when the question takes one, and a several-pick question gets a
/// Submit button.
struct QuestionOptions: View {
    @Environment(\.theme) private var theme
    let choices: [QuestionChoice]
    let multi: Bool
    let other: Bool
    let enabled: Bool
    let compact: Bool
    /// The accessibility identifier of option N is `<idStem>-N`.
    let idStem: String
    /// Another question comes after this one.
    let goesOn: Bool
    let pick: (Int) -> Void
    let submit: ([Int], String?) -> Void
    /// Hears what is picked and typed before it is sent. The draft is then shared: another screen of the same question can change it.
    let keep: ((AnswerDraft) -> Void)?
    private let draft: AnswerDraft?
    /// The option of a one-pick question that was tapped before the person came back to it.
    private let chosen: Int?

    @State private var checked: Set<Int>
    @State private var writing: Bool
    @State private var text: String
    @FocusState private var focused: Bool

    /// `draft` is what the card starts with: an answer that failed is there to send again.
    init(
        choices: [QuestionChoice], multi: Bool = false, other: Bool = false, enabled: Bool = true, compact: Bool = false, draft: AnswerDraft? = nil, idStem: String, goesOn: Bool = false,
        pick: @escaping (Int) -> Void, submit: @escaping ([Int], String?) -> Void, keep: ((AnswerDraft) -> Void)? = nil
    ) {
        self.choices = choices
        self.multi = multi
        self.other = other
        self.enabled = enabled
        self.compact = compact
        self.idStem = idStem
        self.pick = pick
        self.submit = submit
        self.goesOn = goesOn
        self.keep = keep
        self.draft = draft
        chosen = multi ? nil : draft?.picks.first.map(Int.init)
        _checked = State(initialValue: multi ? draft.map { Set($0.picks.map(Int.init)) } ?? Self.picked(choices) : [])
        _writing = State(initialValue: draft?.text != nil)
        _text = State(initialValue: draft?.text ?? "")
    }

    private static func picked(_ choices: [QuestionChoice]) -> Set<Int> { Set(choices.indices.filter { choices[$0].picked }) }

    private var typed: String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    private var canSubmit: Bool {
        enabled && (!checked.isEmpty || (writing && typed != nil))
    }

    var body: some View {
        VStack(spacing: 8) {
            ForEach(Array(choices.enumerated()), id: \.offset) { index, choice in
                if choice.enabled { row(index, choice) }
            }
            if !compact, other || multi {
                VStack(spacing: 8) {
                    if other { otherRow }
                    if multi { submitButton }
                }
                .keptAboveKeyboard(while: focused)
            }
        }
        .onChange(of: Self.picked(choices)) { _, now in checked = now }
        .onChange(of: current) { _, now in keep?(now) }
        .onChange(of: draft) { _, now in follow(now ?? AnswerDraft(picks: [], text: nil)) }
    }

    /// Takes over what another screen changed. Without `keep` the draft is a failed answer, which goes away when it is sent again.
    private func follow(_ shared: AnswerDraft) {
        guard keep != nil, shared != current else { return }
        if multi { checked = Set(shared.picks.map(Int.init)) }
        writing = shared.text != nil
        text = shared.text ?? text
    }

    /// Typed words take the place of the tap on a one-pick question.
    private var current: AnswerDraft {
        let picks = multi ? checked.sorted() : typed == nil || !writing ? [chosen].compactMap { $0 } : []
        return AnswerDraft(picks: picks.map(UInt32.init), text: writing ? text : nil)
    }

    private func row(_ index: Int, _ choice: QuestionChoice) -> some View {
        Button {
            if multi {
                if checked.contains(index) { checked.remove(index) } else { checked.insert(index) }
            } else {
                pick(index)
            }
        } label: {
            HStack(spacing: 12) {
                if multi {
                    Image(systemName: checked.contains(index) ? "checkmark.square.fill" : "square")
                        .foregroundStyle(checked.contains(index) ? theme.color("accent") : theme.color("muted"))
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(choice.words)
                        .font(compact ? .subheadline : .body)
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(compact ? 2 : nil)
                    if choice.isRecommended {
                        Text("Recommended")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(theme.color("foreground"))
                    }
                    if let detail = choice.detail, !compact {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(theme.color("muted"))
                    }
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: 8)
                if !multi { chevron(chosen == index ? "checkmark" : "chevron.right") }
            }
        }
        .buttonStyle(AnswerRowStyle())
        .disabled(!enabled || !choice.enabled)
        .accessibilityAddTraits(chosen == index ? .isSelected : [])
        .accessibilityIdentifier("\(idStem)-\(index + 1)")
    }

    private func chevron(_ name: String) -> some View {
        Image(systemName: name)
            .font(.footnote.weight(.semibold))
            .foregroundStyle(theme.color("muted"))
            .accessibilityHidden(true)
    }

    private var otherRow: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                writing.toggle()
                focused = writing
            } label: {
                HStack(spacing: 12) {
                    Text("Answer in your own words")
                        .font(.body)
                        .foregroundStyle(theme.color("foreground"))
                    Spacer(minLength: 8)
                    chevron(writing ? "chevron.down" : "chevron.right")
                }
            }
            .buttonStyle(AnswerRowStyle())
            .disabled(!enabled)
            .accessibilityIdentifier("\(idStem)-other")
            if writing {
                HStack(spacing: 8) {
                    TextField("Your answer", text: $text, axis: .vertical)
                        .lineLimit(1...4)
                        .focused($focused)
                        .modifier(QuestionField())
                        .accessibilityIdentifier("\(idStem)-text")
                    if !multi {
                        Button(goesOn ? "Next" : "Send") { submit([], typed) }
                            .buttonStyle(.borderedProminent)
                            .tint(theme.color("accent"))
                            .disabled(!enabled || typed == nil)
                            .accessibilityIdentifier("\(idStem)-send")
                    }
                }
            }
        }
    }

    private var submitButton: some View {
        Button {
            submit(checked.sorted(), writing ? typed : nil)
        } label: {
            Text(goesOn ? "Next" : "Submit")
                .font(.body.weight(.semibold))
                .frame(maxWidth: .infinity, minHeight: 44)
        }
        .buttonStyle(.borderedProminent)
        .tint(theme.color("accent"))
        .disabled(!canSubmit)
        .accessibilityIdentifier("\(idStem)-submit")
    }
}

struct QuestionWords: View {
    @Environment(\.theme) private var theme
    let text: String
    let font: Font

    var body: some View {
        PlainText(text: text)
            .font(font)
            .foregroundStyle(theme.color("foreground"))
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .textSelection(.enabled)
    }
}

/// A row of an answer list. Its fill is a tint of the text's colour, so it stands out on every surface a question sits on.
struct AnswerRowStyle: ButtonStyle {
    @Environment(\.theme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        configuration.label
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
            .background(theme.color("foreground").opacity(configuration.isPressed ? 0.18 : 0.07), in: shape)
            .overlay { shape.strokeBorder(theme.color("foreground").opacity(0.2)) }
            .opacity(isEnabled ? 1 : 0.5)
            .contentShape(shape)
    }
}

/// A text field on a question. It has the answer rows' outline: the themes' field fill is close to the page in light, and the same as a raised card.
struct QuestionField: ViewModifier {
    @Environment(\.theme) private var theme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
        content
            .padding(10)
            .foregroundStyle(theme.color("foreground"))
            .background(theme.color("input"), in: shape)
            .overlay { shape.strokeBorder(theme.color("foreground").opacity(0.2)) }
    }
}

/// What a question whose answer failed says under its options.
struct QuestionFailure: View {
    @Environment(\.theme) private var theme
    let message: String?
    /// The words that were not sent, when the question has no field to show them in.
    var typed: String?

    var body: some View {
        if let message {
            Label(message, systemImage: "exclamationmark.triangle")
                .font(.caption)
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("needs-you-failed")
            if let typed {
                Text("Your answer: \(typed)")
                    .font(.caption)
                    .foregroundStyle(theme.color("muted"))
                    .textSelection(.enabled)
            }
        }
    }
}

extension NeedsYouItem {
    /// A question of several picks answers through `itemAnswer`, so its options are enabled though they carry no one-tap answer. An ask of
    /// several questions has neither: `AskQuestions` answers it.
    var choices: [QuestionChoice] {
        options.map { QuestionChoice(label: $0.label, detail: $0.detail, enabled: $0.answer != nil || multi, picked: $0.picked, flag: source == .ask ? $0.recommended : nil) }
    }

    var takesAnswer: Bool { ask != nil || other || choices.contains(where: \.enabled) }

    /// The options that are listed as words, since the phone cannot send them.
    var unanswerable: [NeedsYouOption] { source == .ask ? [] : zip(options, choices).filter { !$0.1.enabled }.map(\.0) }
}

extension NeedsYouItem {
    /// The same item with only the options at `offsets`, for a surface with room for a few.
    func limited(to offsets: [Int]) -> NeedsYouItem {
        var copy = self
        copy.options = offsets.map { options[$0] }
        return copy
    }
}

extension HubStore {
    /// The words and the answers of an item: the whole of a `ktrl ask`, or the one question of another source.
    @ViewBuilder
    func question(_ item: NeedsYouItem, font: Font, idStem: String) -> some View {
        if let ask = item.ask {
            askQuestions(ask, font: font, idStem: idStem)
        } else {
            QuestionWords(text: item.question, font: font)
            questionOptions(for: item, idStem: idStem)
        }
    }

    func askQuestions(_ ask: Ask, font: Font = .body, idStem: String) -> some View {
        AskQuestions(ask: ask, draft: draft(of: ask), enabled: canWrite && !isSending(ask), font: font, idStem: idStem) { answer in
            Task { await self.send(answer, for: ask) }
        }
    }

    /// The question card's callbacks for an item: a one-tap option, or picks and typed text.
    func questionOptions(for item: NeedsYouItem, idStem: String, compact: Bool = false) -> some View {
        QuestionOptions(
            choices: item.choices, multi: item.multi, other: item.other, enabled: canWrite, compact: compact, draft: answerDraft(item), idStem: idStem,
            pick: { index in Task { await self.answer(item, option: index) } },
            submit: { picks, text in Task { await self.answer(item, picks: picks.map(UInt32.init), text: text) } })
            // What the person picked or typed belongs to one question, and a terminal's next one comes under the same item id.
            .id([item.question, "\(item.round)"] + item.options.map(\.label))
    }
}

/// Where a Needs you item opens. A part of a session opens inside its session, so its name and other parts stay in reach.
enum QuestionPlace: Equatable {
    case session(SessionRef)
    case looseTerminal(LooseTerminalRef)

    /// Nil for an item with neither, such as a plugin approval.
    init?(_ item: NeedsYouItem) {
        if let session = item.session {
            self = .session(SessionRef(id: session, part: item.terminal ?? item.agent.map { "agent:\($0)" }))
        } else if let terminal = item.terminal {
            self = .looseTerminal(LooseTerminalRef(address: terminal, name: item.title, machine: item.machine))
        } else {
            return nil
        }
    }
}
