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

/// The options of a question as plain rows with hairlines between them: the label in the foreground colour, the description muted,
/// a chevron (or a checkbox when several may be picked). One tap on a row answers. An "Other..." row opens a text field when the
/// ask takes an answer of the person's own, and a several-pick question gets a Submit button.
struct QuestionOptions: View {
    @Environment(\.theme) private var theme
    let choices: [QuestionChoice]
    let multi: Bool
    let other: Bool
    let enabled: Bool
    let compact: Bool
    /// The accessibility identifier of option N is `<idStem>-N`.
    let idStem: String
    let pick: (Int) -> Void
    let submit: ([Int], String?) -> Void

    @State private var checked: Set<Int>
    @State private var writing: Bool
    @State private var text: String
    @FocusState private var focused: Bool

    /// `draft` is what the card starts with: an answer that failed is there to send again.
    init(
        choices: [QuestionChoice], multi: Bool = false, other: Bool = false, enabled: Bool = true, compact: Bool = false, draft: AnswerDraft? = nil, idStem: String,
        pick: @escaping (Int) -> Void, submit: @escaping ([Int], String?) -> Void
    ) {
        self.choices = choices
        self.multi = multi
        self.other = other
        self.enabled = enabled
        self.compact = compact
        self.idStem = idStem
        self.pick = pick
        self.submit = submit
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
        VStack(spacing: 0) {
            ForEach(Array(choices.enumerated()), id: \.offset) { index, choice in
                if choice.enabled {
                    hairline
                    row(index, choice)
                }
            }
            if other && !compact {
                hairline
                otherRow
            }
            if multi && !compact {
                submitButton
            }
        }
        .onChange(of: Self.picked(choices)) { _, now in checked = now }
    }

    private var hairline: some View {
        Rectangle().fill(theme.color("border")).frame(height: 0.5)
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
                    Text(choice.label)
                        .font(compact ? .subheadline : .body)
                        .foregroundStyle(theme.color("foreground"))
                        .multilineTextAlignment(.leading)
                        .lineLimit(compact ? 2 : nil)
                    if let detail = choice.detail, !compact {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(theme.color("muted"))
                            .multilineTextAlignment(.leading)
                    }
                }
                Spacer(minLength: 8)
                if !multi {
                    Image(systemName: "chevron.right")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(theme.color("dim"))
                }
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled || !choice.enabled)
        .opacity(choice.enabled ? 1 : 0.5)
        .accessibilityIdentifier("\(idStem)-\(index + 1)")
    }

    private var otherRow: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                writing.toggle()
                focused = writing
            } label: {
                HStack(spacing: 12) {
                    Text("Other\u{2026}")
                        .font(.body)
                        .foregroundStyle(theme.color("foreground"))
                    Spacer(minLength: 8)
                    Image(systemName: writing ? "chevron.down" : "chevron.right")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(theme.color("dim"))
                }
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!enabled)
            .accessibilityIdentifier("\(idStem)-other")
            if writing {
                HStack(spacing: 8) {
                    TextField("Your answer", text: $text, axis: .vertical)
                        .lineLimit(1...4)
                        .focused($focused)
                        .padding(10)
                        .background(theme.color("input"), in: RoundedRectangle(cornerRadius: 10))
                        .foregroundStyle(theme.color("foreground"))
                        .accessibilityIdentifier("\(idStem)-text")
                    if !multi {
                        Button("Send") { submit([], typed) }
                            .buttonStyle(.borderedProminent)
                            .tint(theme.color("accent"))
                            .disabled(!enabled || typed == nil)
                            .accessibilityIdentifier("\(idStem)-send")
                    }
                }
                .padding(.bottom, 8)
            }
        }
    }

    private var submitButton: some View {
        Button {
            submit(checked.sorted(), writing ? typed : nil)
        } label: {
            Text("Submit")
                .font(.body.weight(.semibold))
                .frame(maxWidth: .infinity, minHeight: 44)
        }
        .buttonStyle(.borderedProminent)
        .tint(theme.color("accent"))
        .disabled(!canSubmit)
        .padding(.top, 8)
        .accessibilityIdentifier("\(idStem)-submit")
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
    /// A question of several picks answers through `itemAnswer`, so its options are enabled though they carry no one-tap answer. An ask
    /// of several questions has neither: it is answered on the desktop.
    var choices: [QuestionChoice] {
        options.map { QuestionChoice(label: $0.label, detail: $0.detail, enabled: $0.answer != nil || multi, picked: $0.picked) }
    }

    var takesAnswer: Bool { other || choices.contains(where: \.enabled) }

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
