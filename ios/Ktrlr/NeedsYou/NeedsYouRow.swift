import KtrlrCore
import SwiftUI

/// One item: who asks, the question, and a button for each option the phone can answer. Options it cannot answer are listed as
/// words, with a way to open the session or terminal that holds them.
struct NeedsYouRow: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let item: NeedsYouItem

    private var state: AnswerState? { store.answerStates[item.id] }
    private var answerable: [(offset: Int, element: NeedsYouOption)] {
        Array(item.options.enumerated()).filter { $0.element.answer != nil }
    }
    private var unanswerable: [NeedsYouOption] { item.options.filter { $0.answer == nil } }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            Text(item.question)
                .font(.body)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(answerable, id: \.offset) { index, option in
                AnswerOptionButton(item: item, index: index, option: option, style: .row)
            }
            if !unanswerable.isEmpty {
                Text(unanswerable.map(\.label).joined(separator: " \u{00b7} "))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            footer
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("needs-you-\(item.title)")
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            StatusMark(entry: StatusTable.agentEntry("blocked"), size: 14)
            Text(item.title)
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
            if !item.repo.isEmpty {
                Text(item.repo)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            if item.atMs > 0 {
                Text(Date(timeIntervalSince1970: Double(item.atMs) / 1000), format: .relative(presentation: .numeric, unitsStyle: .narrow))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private var footer: some View {
        switch state {
        case .sent:
            Label("Sent", systemImage: "paperplane")
                .font(.caption.weight(.medium))
                .foregroundStyle(theme.color("working"))
                .accessibilityIdentifier("needs-you-sent")
        case .failed(_, let message):
            Label(message, systemImage: "exclamationmark.triangle")
                .font(.caption)
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("needs-you-failed")
        case .elsewhere:
            Label("Answered elsewhere", systemImage: "checkmark.circle")
                .font(.caption)
                .foregroundStyle(.secondary)
        case .sending, nil:
            openLink
        }
    }

    @ViewBuilder
    private var openLink: some View {
        if item.terminal != nil, !store.terminalsSupported {
            Label("Terminals over ssh come next", systemImage: "terminal")
                .font(.caption)
                .foregroundStyle(.secondary)
                .frame(minHeight: 44, alignment: .leading)
                .accessibilityIdentifier("needs-open-terminal-\(item.id)")
        } else if let terminal = item.terminal {
            NavigationLink(value: LooseTerminalRef(address: terminal, name: item.title)) {
                Label("Open terminal", systemImage: "terminal")
                    .font(.subheadline.weight(.medium))
                    .frame(minHeight: 44, alignment: .leading)
            }
            .disabled(!store.canWrite)
            .accessibilityIdentifier("needs-open-terminal-\(item.id)")
        } else if let session = item.session {
            NavigationLink(value: SessionRef(id: session)) {
                Label("Open session", systemImage: "arrow.up.right.square")
                    .font(.subheadline.weight(.medium))
                    .frame(minHeight: 44, alignment: .leading)
            }
            .disabled(!store.canWrite)
        } else if item.source == .pluginApproval {
            Text("Answer it in the desktop app.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }
}

/// One tap on an option of an item: the button of a Needs you row and of the banner, so both send through `HubStore.answer` and
/// show the same states.
struct AnswerOptionButton: View {
    enum Style {
        case row
        /// In the banner, one under the other.
        case banner
        /// In the banner, side by side: the label stays on one line, so the row does not fit when the words are long.
        case bannerInline
    }

    @Environment(HubStore.self) private var store
    let item: NeedsYouItem
    let index: Int
    let option: NeedsYouOption
    let style: Style

    private var state: AnswerState? { store.answerStates[item.id] }

    var body: some View {
        Button {
            Task { await store.answer(item, option: index) }
        } label: {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(option.label)
                        .font(style == .row ? .body.weight(.medium) : .subheadline.weight(.medium))
                        .multilineTextAlignment(.leading)
                        .lineLimit(lineLimit)
                        .fixedSize(horizontal: style == .bannerInline, vertical: false)
                    if style == .row, let detail = option.detail {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.leading)
                    }
                }
                Spacer(minLength: 0)
                if case .sending(let chosen) = state, chosen == index {
                    ProgressView()
                } else if case .sent(let chosen) = state, chosen == index {
                    Image(systemName: "checkmark")
                }
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: style == .bannerInline ? .center : .leading)
        }
        .buttonStyle(.bordered)
        .controlSize(style == .row ? .regular : .small)
        .disabled(!store.canWrite || isBusy)
        .accessibilityIdentifier("\(style == .row ? "needs-option" : "banner-option")-\(item.id)-\(index + 1)")
    }

    private var lineLimit: Int? {
        switch style {
        case .row: nil
        case .banner: 2
        case .bannerInline: 1
        }
    }

    private var isBusy: Bool {
        switch state {
        case .sending, .sent, .elsewhere: true
        case .failed, nil: false
        }
    }
}
