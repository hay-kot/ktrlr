import KtrlrCore
import SwiftUI
import UIKit

/// The banner over every screen: a new question with its one-tap answers, or a quieter line for a turn that finished. It sits
/// in the root overlay, so it is above the tree and the pushed screens and below the system's own UI, and under the header on
/// screen (`keepsBannerBelow`), so back, the title and the header's buttons stay in reach.
struct BannerHost: View {
    @Environment(HubStore.self) private var store
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Where the root's overlay starts on the screen.
    @State private var origin: CGFloat = 0

    var body: some View {
        let entry = center.policy.current
        ZStack(alignment: .top) {
            if let entry {
                content(for: entry)
                    .id(entry.id)
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
            }
        }
        .padding(.top, max(0, center.edges.top - origin))
        .animation(reduceMotion ? .easeInOut(duration: 0.15) : .spring(duration: 0.35, bounce: 0.15), value: entry?.id)
        // The whole overlay, to read where it starts; it draws nothing, so touches beside the banner go through.
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { origin = $0 }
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
    let announcement: String
    let haptic: Haptic

    enum Haptic { case alert, light }

    @GestureState private var touching = false
    @State private var dragOffset: CGFloat = 0

    private struct HideKey: Equatable {
        let id: String
        let touching: Bool
        let voiceOver: Bool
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
            .task(id: HideKey(id: entry.id, touching: touching, voiceOver: UIAccessibility.isVoiceOverRunning)) {
                guard !touching else { return }
                try? await Task.sleep(for: .seconds(BannerPolicy.seconds(for: entry, voiceOver: UIAccessibility.isVoiceOverRunning)))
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
    func bannerBehavior(_ entry: BannerEntry, announcement: String, haptic: BannerBehavior.Haptic) -> some View {
        modifier(BannerBehavior(entry: entry, announcement: announcement, haptic: haptic))
    }
}

/// A new question: who asks and where, the question, the options the phone can answer in one tap, and a way into the session.
struct NeedsYouBanner: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    let entry: BannerEntry
    let item: NeedsYouItem
    let more: Int

    private static let optionLimit = 3

    private var answerable: [(offset: Int, element: NeedsYouOption)] {
        Array(item.options.enumerated()).filter { $0.element.answer != nil }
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
                store.questionOptions(for: item.limited(to: options.map(\.offset)), idStem: "banner-option-\(item.id)", compact: true)
            }
            if let failure = store.answerFailure(item) {
                Label(failure, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .accessibilityIdentifier("banner-failed")
            }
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
                .accessibilityHint("Shows all that needs you")
                .accessibilityIdentifier("banner-more")
            }
        }
        .padding(14)
        .bannerCard(cornerRadius: 26)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("banner")
        .bannerBehavior(entry, announcement: "Needs you. \(item.title) on \(devices.label(of: item.machine)) asks: \(item.question)", haptic: .alert)
    }

    private var header: some View {
        QuestionHeader(title: item.title, tag: item.header, place: place)
    }

    private var place: String {
        [item.repo.isEmpty ? nil : item.repo, devices.label(of: item.machine)].compactMap { $0 }.joined(separator: " \u{00b7} ")
    }

    private var opensHint: String {
        item.terminal != nil || item.session != nil ? "Opens the session" : "Shows all that needs you"
    }

    private func open() {
        center.dismiss(entry.id)
        nav.open(QuestionPlace(item))
    }
}

/// A turn that finished while the person was elsewhere: one line, no buttons, gone sooner. A tap opens the session.
struct FinishedBanner: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(BannerCenter.self) private var center
    @Environment(AppNavigation.self) private var nav
    let entry: BannerEntry
    let session: Session

    private var machine: String { devices.label(of: session.machine) }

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
                Text(machine)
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
        .accessibilityLabel("\(session.name) finished on \(machine)")
        .accessibilityHint("Opens the session")
        .accessibilityIdentifier("banner-finished")
        .bannerBehavior(entry, announcement: "\(session.name) finished on \(machine)", haptic: .light)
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
            // The swipe takes the whole card, and only the card: a touch beside it reaches the screen under it.
            .contentShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
            .shadow(color: theme.color("shadow"), radius: 14, y: 6)
            .padding(.horizontal, 10)
            .padding(.top, 4)
    }
}
