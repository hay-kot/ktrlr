import KtrlrCore
import SwiftUI

extension SessionAction {
    var title: String {
        switch self {
        case .start: "Start"
        case .stop: "Stop"
        case .recycle: "Recycle"
        case .rename: "Rename"
        }
    }

    var symbol: String {
        switch self {
        case .start: "play"
        case .stop: "stop"
        case .recycle: "arrow.triangle.2.circlepath"
        case .rename: "pencil"
        }
    }

    /// Ends something the person may still want: shown in the destructive colour and always behind a confirmation.
    var isDestructive: Bool { self == .stop || self == .recycle }

    /// The past tense for "Couldn't ..." messages.
    var verb: String { title.lowercased() }
}

/// Where the recycle sheet is: the daemon's check comes first, and the Recycle button exists only once it found nothing to lose.
enum RecycleStep: Equatable {
    case checking
    case confirm(RecycleRisk)
    /// Work would be lost: the lists are shown and there is no way to go on from the phone.
    case refused(RecycleRisk)
    case recycling(RecycleRisk)
    case failed(String)

    static func after(_ risk: RecycleRisk) -> RecycleStep {
        recycleRefused(risk: risk) ? .refused(risk) : .confirm(risk)
    }
}

/// One list of the refusal: its heading with the count, and the git lines.
struct RiskSection: Equatable, Identifiable {
    let title: String
    let lines: [String]
    var id: String { title }

    static func sections(of risk: RecycleRisk) -> [RiskSection] {
        [("Changed files", risk.dirty), ("Unpushed commits", risk.unpushed)]
            .filter { !$0.1.isEmpty }
            .map { RiskSection(title: "\($0.0) (\($0.1.count))", lines: $0.1) }
    }
}

/// The lifecycle actions of one screen: which dialog is open and which sessions have a call in flight. The session screen and
/// the Sessions list each own one, so a dialog opens over the screen that asked.
@MainActor @Observable
final class SessionLifecycle {
    struct Target: Equatable, Identifiable {
        let id: String
        let name: String
    }

    struct Failure: Equatable {
        let title: String
        let message: String
    }

    var stopping: Target?
    var renaming: Target?
    var newName = ""
    var recycling: Target?
    private(set) var recycleStep = RecycleStep.checking
    var failure: Failure?
    private(set) var busy: Set<String> = []
    /// Called after a session was recycled, so its own screen can close.
    var onRecycled: (String) -> Void = { _ in }

    /// A tap on an action: Start runs at once, the others open their dialog first.
    func choose(_ action: SessionAction, for session: Session, store: HubStore) {
        let target = Target(id: session.id, name: session.name)
        switch action {
        case .start:
            Task { await run(.start, on: target, store: store) }
        case .stop:
            stopping = target
        case .rename:
            newName = session.name
            renaming = target
        case .recycle:
            recycleStep = .checking
            recycling = target
            Task { await check(target, store: store) }
        }
    }

    func run(_ action: SessionAction, on target: Target, store: HubStore) async {
        guard busy.insert(target.id).inserted else { return }
        defer { busy.remove(target.id) }
        do {
            try await store.run(action, on: target.id)
        } catch {
            failure = Failure(title: "Couldn't \(action.verb) \(target.name)", message: error.plainText)
        }
    }

    /// The alert has cleared `renaming` by the time its button's task runs, so the target comes from the alert.
    func rename(_ target: Target, store: HubStore) async {
        let name = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != target.name, busy.insert(target.id).inserted else { return }
        defer { busy.remove(target.id) }
        do {
            try await store.rename(target.id, to: name)
        } catch {
            failure = Failure(title: "Couldn't rename \(target.name)", message: error.plainText)
        }
    }

    private func check(_ target: Target, store: HubStore) async {
        do {
            let risk = try await store.recycleRisk(of: target.id)
            if recycling == target { recycleStep = .after(risk) }
        } catch {
            if recycling == target { recycleStep = .failed(error.plainText) }
        }
    }

    /// The confirmed recycle. The daemon checks again, so work made since the sheet opened still refuses it.
    func recycle(store: HubStore) async {
        guard let target = recycling, case .confirm(let risk) = recycleStep, busy.insert(target.id).inserted else { return }
        defer { busy.remove(target.id) }
        recycleStep = .recycling(risk)
        do {
            switch try await store.recycle(target.id) {
            case .recycled:
                if recycling == target { recycling = nil }
                onRecycled(target.id)
            case .refused(let risk):
                recycleStep = .refused(risk)
            }
        } catch {
            recycleStep = .failed(error.plainText)
        }
    }
}

/// The buttons of a session's actions, for a menu or a context menu. Only what the core says the session offers is listed.
struct SessionActionButtons: View {
    @Environment(HubStore.self) private var store
    let session: Session
    let lifecycle: SessionLifecycle

    var body: some View {
        ForEach(sessionActions(session: session), id: \.self) { action in
            Button(role: action.isDestructive ? .destructive : nil) {
                lifecycle.choose(action, for: session, store: store)
            } label: {
                Label(action.title, systemImage: action.symbol)
            }
            .disabled(!store.canWrite || lifecycle.busy.contains(session.id))
            .accessibilityIdentifier("session-action-\(action.verb)")
        }
    }
}

/// The trailing swipe of a session row: Stop for a running session, Start for a stopped one. Stop still asks, so the swipe
/// never ends a turn by itself.
struct SessionSwipeAction: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let session: Session
    let lifecycle: SessionLifecycle

    var body: some View {
        if store.canWrite, let action = sessionActions(session: session).first(where: { $0 == .stop || $0 == .start }) {
            Button {
                lifecycle.choose(action, for: session, store: store)
            } label: {
                Label(action.title, systemImage: action.symbol)
            }
            .tint(theme.color(action == .stop ? "danger" : "accent"))
            .accessibilityIdentifier("session-swipe-\(action.verb)")
        }
    }
}

extension View {
    /// The dialogs of a screen's lifecycle actions: the Stop confirmation, the rename field, the recycle sheet and failures.
    func sessionLifecycle(_ lifecycle: SessionLifecycle) -> some View {
        modifier(SessionLifecycleDialogs(lifecycle: lifecycle))
    }
}

private struct SessionLifecycleDialogs: ViewModifier {
    @Environment(HubStore.self) private var store
    @Bindable var lifecycle: SessionLifecycle

    func body(content: Content) -> some View {
        content
            .confirmationDialog(
                "Stop \(lifecycle.stopping?.name ?? "session")?",
                isPresented: Binding(get: { lifecycle.stopping != nil }, set: { if !$0 { lifecycle.stopping = nil } }),
                titleVisibility: .visible,
                presenting: lifecycle.stopping
            ) { target in
                Button("Stop session", role: .destructive) {
                    Task { await lifecycle.run(.stop, on: target, store: store) }
                }
                .accessibilityIdentifier("session-stop-confirm")
                Button("Cancel", role: .cancel) {}
            } message: { _ in
                Text("Its agent and shells end, and a turn in progress is cut off. The checkout stays, and Start runs the session again.")
            }
            .alert("Rename session", isPresented: Binding(get: { lifecycle.renaming != nil }, set: { if !$0 { lifecycle.renaming = nil } }), presenting: lifecycle.renaming) { target in
                TextField("Name", text: $lifecycle.newName)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                Button("Rename") { Task { await lifecycle.rename(target, store: store) } }
                Button("Cancel", role: .cancel) {}
            }
            .alert(
                lifecycle.failure?.title ?? "",
                isPresented: Binding(get: { lifecycle.failure != nil }, set: { if !$0 { lifecycle.failure = nil } }),
                presenting: lifecycle.failure
            ) { _ in
                Button("OK", role: .cancel) {}
            } message: { failure in
                Text(failure.message)
            }
            .sheet(item: $lifecycle.recycling) { target in
                RecycleSheet(target: target, lifecycle: lifecycle)
                    .presentationDetents([.medium, .large])
            }
    }
}

/// What a recycle would lose, read before anything is changed. With work at risk the sheet lists it and only closes.
struct RecycleSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let target: SessionLifecycle.Target
    let lifecycle: SessionLifecycle

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    RecycleBody(step: lifecycle.recycleStep)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(20)
            }
            .background(theme.color("background"))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(isRefused ? "Close" : "Cancel") { lifecycle.recycling = nil }
                        .accessibilityIdentifier("recycle-close")
                }
            }
            .safeAreaInset(edge: .bottom) { confirm }
        }
    }

    private var isRefused: Bool {
        if case .refused = lifecycle.recycleStep { true } else { false }
    }

    private var title: String {
        isRefused ? "Can't recycle \(target.name)" : "Recycle \(target.name)?"
    }

    /// The one button that recycles. It is not in the sheet until the check found nothing to lose, so a second tap on the
    /// spot where the menu was cannot answer it.
    @ViewBuilder
    private var confirm: some View {
        switch lifecycle.recycleStep {
        case .confirm, .recycling:
            Button(role: .destructive) {
                Task { await lifecycle.recycle(store: store) }
            } label: {
                HStack(spacing: 8) {
                    if working { ProgressView() }
                    Text(working ? "Recycling" : "Recycle session")
                }
                .font(.body.weight(.semibold))
                .frame(maxWidth: .infinity, minHeight: 50)
            }
            .buttonStyle(.borderedProminent)
            .tint(theme.color("danger"))
            .disabled(working || !store.canWrite)
            .padding(.horizontal, 20)
            .padding(.bottom, 8)
            .accessibilityIdentifier("recycle-confirm")
        case .checking, .refused, .failed:
            EmptyView()
        }
    }

    private var working: Bool {
        if case .recycling = lifecycle.recycleStep { true } else { false }
    }
}

/// The words and lists of the recycle sheet for one step, apart from its buttons so a test can draw each step.
struct RecycleBody: View {
    @Environment(\.theme) private var theme
    let step: RecycleStep

    var body: some View {
        switch step {
        case .checking:
            HStack(spacing: 10) {
                ProgressView()
                Text("Checking for unsaved work\u{2026}").foregroundStyle(theme.color("muted"))
            }
            .accessibilityIdentifier("recycle-checking")
        case .confirm(let risk), .recycling(let risk):
            Text(Self.allClear(risk))
                .foregroundStyle(theme.color("muted"))
                .accessibilityIdentifier("recycle-clear")
            Text("Its terminals end and its name is free again.")
                .foregroundStyle(theme.color("muted"))
        case .refused(let risk):
            Label("This session has work that would be lost. Commit and push it, then recycle again.", systemImage: "exclamationmark.triangle")
                .foregroundStyle(theme.color("warning"))
                .accessibilityIdentifier("recycle-refused")
            if let branch = risk.branch {
                Text("On \(branch)").font(.subheadline).foregroundStyle(theme.color("muted"))
            }
            ForEach(RiskSection.sections(of: risk)) { section in
                VStack(alignment: .leading, spacing: 6) {
                    Text(section.title).font(.subheadline.weight(.semibold)).foregroundStyle(theme.color("foreground"))
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(section.lines.enumerated()), id: \.offset) { _, line in
                            Text(line)
                                .font(.system(.footnote, design: .monospaced))
                                .foregroundStyle(theme.color("foreground"))
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(12)
                    .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: 10))
                }
            }
        case .failed(let message):
            Label(message, systemImage: "exclamationmark.triangle")
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("recycle-failed")
        }
    }

    static func allClear(_ risk: RecycleRisk) -> String {
        if risk.reason != nil { return "This session has no checkout, so nothing can be lost." }
        if !risk.owned { return "Its folder is yours and stays as it is." }
        return "No uncommitted or unpushed work."
    }
}
