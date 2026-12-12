import KtrlrCore
import SwiftUI
import UIKit

/// The banner over every screen: a new question with its one-tap answers, or a quieter line for a turn that finished. It sits
/// in the root overlay, so it is above the tabs and the pushed screens and below the system's own UI.
struct BannerHost: View {
    @Environment(HubStore.self) private var store
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let entry = center.policy.current
        ZStack(alignment: .top) {
            if let entry {
                content(for: entry)
                    .id(entry.id)
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
            }
        }
        .animation(reduceMotion ? .easeInOut(duration: 0.15) : .spring(duration: 0.35, bounce: 0.15), value: entry?.id)
    }

    @ViewBuilder
    private func content(for entry: BannerEntry) -> some View {
        switch entry.kind {
        case .needsYou(let id):
            if let item = store.needsYou.first(where: { $0.id == id }) {
                NeedsYouBanner(entry: entry, item: item, more: center.policy.moreCount)
            }
        case .finished(let id):
            if let session = store.snapshot.sessions.first(where: { $0.id == id }) {
                FinishedBanner(entry: entry, session: session)
            }
        }
    }
}

/// How long a banner stays, the touch that holds it and the swipe up that sends it away.
private struct BannerBehavior: ViewModifier {
    @Environment(BannerCenter.self) private var center
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let entry: BannerEntry
    let seconds: Double
    let announcement: String
    let haptic: Haptic

    enum Haptic { case alert, light }

    @GestureState private var touching = false
    @State private var dragOffset: CGFloat = 0

    private struct HideKey: Equatable {
        let id: String
        let touching: Bool
        let seconds: Double
    }

    func body(content: Content) -> some View {
        content
            .offset(y: dragOffset)
            .simultaneousGesture(DragGesture(minimumDistance: 0).updating($touching) { _, state, _ in state = true })
            // High priority, so a swipe that starts on a button is a swipe and does not press it; a tap never moves 10 pt.
            .highPriorityGesture(
                DragGesture(minimumDistance: 10)
                    .onChanged { value in dragOffset = min(0, value.translation.height) }
                    .onEnded { value in
                        if value.translation.height < -24 || value.predictedEndTranslation.height < -80 {
                            center.dismiss(entry.id)
                        } else {
                            withAnimation(reduceMotion ? nil : .spring(duration: 0.25)) { dragOffset = 0 }
                        }
                    }
            )
            // A held banner stays; a released one starts its time again.
            .task(id: HideKey(id: entry.id, touching: touching, seconds: seconds)) {
                guard !touching else { return }
                try? await Task.sleep(for: .seconds(seconds * (UIAccessibility.isVoiceOverRunning ? 3 : 1)))
                if !Task.isCancelled { center.dismiss(entry.id) }
            }
            .onAppear {
                switch haptic {
                case .alert: UINotificationFeedbackGenerator().notificationOccurred(.warning)
                case .light: UIImpactFeedbackGenerator(style: .light).impactOccurred()
                }
                UIAccessibility.post(notification: .announcement, argument: announcement)
            }
            .accessibilityAction(named: "Dismiss") { center.dismiss(entry.id) }
            .accessibilityAction(.escape) { center.dismiss(entry.id) }
    }
}

private extension View {
    func bannerBehavior(_ entry: BannerEntry, seconds: Double, announcement: String, haptic: BannerBehavior.Haptic) -> some View {
        modifier(BannerBehavior(entry: entry, seconds: seconds, announcement: announcement, haptic: haptic))
    }
}

/// A new question: who asks and where, the question, the options the phone can answer in one tap, and a way into the session.
struct NeedsYouBanner: View {
    @Environment(HubStore.self) private var store
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    let entry: BannerEntry
    let item: NeedsYouItem
    let more: Int

    private static let optionLimit = 3

    private var answerable: [(offset: Int, element: NeedsYouOption)] {
        Array(item.options.enumerated()).filter { $0.element.answer != nil }
    }

    /// An answer that went, or one that was given elsewhere, has nothing left to ask: the banner leaves soon after it.
    private var settled: Bool {
        switch store.answerStates[item.id] {
        case .sent, .elsewhere: true
        default: false
        }
    }

    var body: some View {
        let options = Array(answerable.prefix(Self.optionLimit))
        VStack(alignment: .leading, spacing: 8) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: 6) {
                    header
                    Text(item.question)
                        .font(.body)
                        .multilineTextAlignment(.leading)
                        .lineLimit(3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(minHeight: 44, alignment: .topLeading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(opensHint)
            .accessibilityIdentifier("banner-open")

            if !options.isEmpty {
                // Side by side when the words fit on one line, one under the other when they do not.
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { optionButtons(options, fitsOneLine: true) }
                    VStack(spacing: 8) { optionButtons(options, fitsOneLine: false) }
                }
            }
            status
            if more > 0 {
                Button {
                    center.dismissAll()
                    nav.showNeedsYou()
                } label: {
                    Text("+\(more) more")
                        .font(.subheadline.weight(.medium))
                        .frame(maxWidth: .infinity, minHeight: 44, alignment: .center)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(more) more questions")
                .accessibilityHint("Opens Needs you")
                .accessibilityIdentifier("banner-more")
            }
        }
        .padding(14)
        .bannerCard(cornerRadius: 26)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("banner")
        .bannerBehavior(entry, seconds: settled ? 1.5 : 12, announcement: "Needs you. \(item.title) on \(item.machine) asks: \(item.question)", haptic: .alert)
    }

    @ViewBuilder
    private func optionButtons(_ options: [(offset: Int, element: NeedsYouOption)], fitsOneLine: Bool) -> some View {
        ForEach(options, id: \.offset) { index, option in
            AnswerOptionButton(item: item, index: index, option: option, style: fitsOneLine ? .bannerInline : .banner)
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            StatusMark(entry: StatusTable.agentEntry("blocked"), size: 14)
            Text(item.title)
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
            Spacer(minLength: 8)
            Text(place)
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }

    private var place: String {
        [item.repo.isEmpty ? nil : item.repo, item.machine].compactMap { $0 }.joined(separator: " \u{00b7} ")
    }

    @ViewBuilder
    private var status: some View {
        switch store.answerStates[item.id] {
        case .sent:
            Label("Sent", systemImage: "paperplane")
                .font(.caption.weight(.medium))
                .accessibilityIdentifier("banner-sent")
        case .failed(_, let message):
            Label(message, systemImage: "exclamationmark.triangle")
                .font(.caption)
                .accessibilityIdentifier("banner-failed")
        case .elsewhere:
            Label("Answered elsewhere", systemImage: "checkmark.circle")
                .font(.caption)
                .foregroundStyle(.secondary)
        case .sending, nil:
            EmptyView()
        }
    }

    private var opensHint: String {
        item.terminal != nil || item.session != nil ? "Opens the session" : "Opens Needs you"
    }

    private func open() {
        center.dismiss(entry.id)
        if let session = item.session {
            nav.open(session: session)
        } else if let terminal = item.terminal {
            nav.open(terminal: LooseTerminalRef(address: terminal, name: item.title))
        } else {
            nav.showNeedsYou()
        }
    }
}

/// A turn that finished while the person was elsewhere: one line, no buttons, gone sooner. A tap opens the session.
struct FinishedBanner: View {
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    let entry: BannerEntry
    let session: Session

    var body: some View {
        Button {
            center.dismiss(entry.id)
            nav.open(session: session.id)
        } label: {
            HStack(spacing: 8) {
                StatusMark(entry: StatusTable.agentEntry(session.status), size: 14)
                Text(session.name)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Text("finished")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                Spacer(minLength: 8)
                Text(session.machine)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .bannerCard(cornerRadius: 22)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(session.name) finished on \(session.machine)")
        .accessibilityHint("Opens the session")
        .accessibilityIdentifier("banner-finished")
        .bannerBehavior(entry, seconds: 5, announcement: "\(session.name) finished on \(session.machine)", haptic: .light)
    }
}

private extension View {
    func bannerCard(cornerRadius: CGFloat) -> some View {
        modifier(BannerCard(cornerRadius: cornerRadius))
    }
}

private struct BannerCard: ViewModifier {
    @Environment(\.theme) private var theme
    let cornerRadius: CGFloat

    func body(content: Content) -> some View {
        content
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous).strokeBorder(theme.color("border").opacity(0.5), lineWidth: 0.5))
            .shadow(color: theme.color("shadow"), radius: 14, y: 6)
            .padding(.horizontal, 10)
            .padding(.top, 4)
    }
}
