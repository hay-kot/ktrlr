import KtrlrCore
import SwiftUI

/// One open conversation, of one agent of a session: opens it through the hub, keeps the view the Rust core pushes, and sends, stops and
/// answers. The core owns the turns and the status; this holds only what the screen needs between pushes (loading, sending, what went
/// wrong). Attaching another agent drops everything held for the previous one, and each open, push and call checks that it still belongs
/// to the agent on screen, so a late answer for the previous agent never shows under the new one.
@MainActor @Observable
final class ChatStore {
    enum Phase: Equatable {
        case idle
        case loading
        case ready
        case failed(String)
    }

    private(set) var phase = Phase.idle
    private(set) var view: ChatView?
    private(set) var sending = false
    private(set) var stopping = false
    private(set) var changing = false
    /// The last send, stop or answer that failed, until the next one.
    private(set) var problem: String?
    /// Requests whose answer went out, until the daemon's next view no longer asks them.
    private(set) var answered: Set<String> = []
    private(set) var answering: String?
    /// The messages that were not sent whose Send again or Dismiss is on its way.
    private(set) var resolving: Set<String> = []
    let tray = AttachmentTray()
    private var conversation: ConversationProtocol?
    private var session: String?
    private(set) var agent: String?
    private var hub: HubStore?
    /// Moves on whenever the conversation on screen is dropped or replaced. Work that started under an older number is abandoned.
    private(set) var generation = 0
    /// The send that set `sending`. Only that send clears the flag, so a send that ends after `close()` keeps Send disabled until it returns.
    private var sendAttempt: UUID?

    func attach(session: String, agent: String, hub: HubStore) {
        if self.session != session || self.agent != agent { reset() }
        self.session = session
        self.agent = agent
        self.hub = hub
    }

    /// Drops the conversation and everything the screen held for it: its turns, its draft attachments and what its calls left behind.
    private func reset() {
        close()
        view = nil
        sending = false
        sendAttempt = nil
        stopping = false
        changing = false
        problem = nil
        answered = []
        answering = nil
        tray.clear()
    }

    /// Opens the conversation unless it is open or opening. A failure leaves the phase `failed` and a later call tries again.
    func open() async {
        guard let session, let agent, let hub, conversation == nil, phase != .loading else { return }
        let mine = generation
        phase = .loading
        do {
            let opened = try await hub.openConversation(session: session, agent: agent, listener: ChatRelay(store: self, generation: mine))
            guard mine == generation else {
                opened.close()
                return
            }
            adopt(opened)
        } catch {
            guard mine == generation else { return }
            if case HubError.Failed(_, let message) = error {
                phase = .failed(message)
            } else {
                phase = .failed(error.plainText)
            }
        }
    }

    func close() {
        generation += 1
        conversation?.close()
        conversation = nil
        // A stop, change or answer still in flight belongs to the generation dropped here. Its cleanup skips the
        // flags once the generation moves, so they clear now, or the controls stay disabled until the agent changes.
        stopping = false
        changing = false
        answering = nil
        resolving = []
        if phase == .loading || phase == .ready { phase = .idle }
    }

    /// Shows an open conversation. `open` calls it once the hub answers.
    func adopt(_ opened: ConversationProtocol) {
        conversation = opened
        view = opened.view()
        phase = .ready
    }

    func retry() async {
        conversation = nil
        phase = .idle
        await open()
    }

    /// Uploads the tray's files, then sends the message with their paths. True when the chat has it, so the draft can go; the turn itself
    /// arrives as an event. A failure keeps the tray (and the paths of the files already up), so the person can send again.
    func send(_ text: String) async -> Bool {
        guard let conversation, !sending else { return false }
        let mine = generation
        let attempt = UUID()
        sendAttempt = attempt
        sending = true
        problem = nil
        tray.dismissProblem()
        defer {
            if sendAttempt == attempt {
                sendAttempt = nil
                sending = false
                tray.stopUploading()
            }
        }
        do {
            for item in tray.pending {
                tray.setUploading(item.id, true)
                let path = try await conversation.attach(name: item.name, bytes: item.data)
                guard mine == generation else { return false }
                tray.setPath(item.id, path)
            }
            let sent = tray.items.filter { $0.path != nil }.map(\.id)
            // The daemon has the message from here on. The draft clears even when the screen moved on during the send.
            let outcome = try await conversation.send(text: text, attachments: tray.paths)
            if outcome != .held, mine == generation { problem = Self.noAnswer }
            if outcome == .unanswered(shown: false) { return false }
            for id in sent { tray.remove(id) }
            return true
        } catch {
            if mine == generation { problem = Self.words(error) }
            return false
        }
    }

    /// Sends a message that was not sent again, in place of its turn.
    func sendAgain(_ turn: String) async {
        let mine = generation
        await resolve(turn) { conversation in
            if try await conversation.sendAgain(turn: turn) != .held, mine == generation { problem = Self.noAnswer }
        }
    }

    /// Drops a message that was not sent.
    func dismiss(_ turn: String) async {
        await resolve(turn) { try await $0.dismiss(turn: turn) }
    }

    private func resolve(_ turn: String, _ call: (ConversationProtocol) async throws -> Void) async {
        guard let conversation, resolving.insert(turn).inserted else { return }
        let mine = generation
        problem = nil
        defer { if mine == generation { resolving.remove(turn) } }
        do {
            try await call(conversation)
        } catch {
            if mine == generation { problem = Self.words(error) }
        }
    }

    func stop() async {
        guard let conversation, !stopping else { return }
        let mine = generation
        stopping = true
        problem = nil
        defer { if mine == generation { stopping = false } }
        do {
            try await conversation.stop()
        } catch {
            if mine == generation { problem = Self.words(error) }
        }
    }

    /// Sets the model or the effort. The chips change when the daemon's answer or its `conversation.changed` arrives, not before.
    func setModel(_ model: String?, effort: String?) async {
        guard let conversation, !changing else { return }
        await change { try await conversation.setModel(model: model, effort: effort) }
    }

    func setMode(_ mode: String) async {
        guard let conversation, !changing else { return }
        await change { try await conversation.setMode(mode: mode) }
    }

    private func change(_ call: () async throws -> Void) async {
        let mine = generation
        changing = true
        problem = nil
        defer { if mine == generation { changing = false } }
        do {
            try await call()
        } catch {
            if mine == generation { problem = Self.words(error) }
        }
    }

    /// Moves the agent to its terminal and runs `command` there, for a command only the terminal runs. True when the daemon took it.
    func runInTerminal(_ command: String) async -> Bool {
        guard let conversation, !changing else { return false }
        let mine = generation
        changing = true
        problem = nil
        defer { if mine == generation { changing = false } }
        do {
            try await conversation.runInTerminal(command: command)
            return mine == generation
        } catch {
            if mine == generation { problem = Self.words(error) }
            return false
        }
    }

    func showEarlier() {
        conversation?.showEarlier()
    }

    /// Sends one tap of the docked ask. `not_found` and `conflict` mean it was answered elsewhere.
    func answer(_ ask: ChatAsk, option: NeedsYouOption) async {
        guard let answer = option.answer, let hub, answering == nil else { return }
        let mine = generation
        answering = ask.request
        problem = nil
        defer { if mine == generation { answering = nil } }
        do {
            try await hub.send(answer: answer)
            if mine == generation { answered.insert(ask.request) }
        } catch HubError.Failed(let kind, let message) {
            guard mine == generation else { return }
            if kind == "not_found" || kind == "conflict" {
                answered.insert(ask.request)
                problem = "Answered elsewhere"
            } else {
                problem = message
            }
        } catch {
            if mine == generation { problem = error.plainText }
        }
    }

    fileprivate func apply(view: ChatView, generation pushed: Int) {
        guard pushed == generation else { return }
        self.view = view
        // The chat moved, so it says itself what became of the message.
        if problem == Self.noAnswer { problem = nil }
        if phase == .ready || conversation != nil { phase = .ready }
        let asking = view.ask?.request
        answered = answered.filter { $0 == asking }
    }

    static let noAnswer = "The hub did not answer. Your message may still have gone, so check the chat before you send it again."

    private static func words(_ error: Error) -> String {
        if case HubError.Failed(_, let message) = error { return message }
        return error.plainText
    }
}

/// Receives one conversation's pushes on the core's threads and hands them to the store on the main queue, in order. It belongs to the
/// generation that opened it, so a push that was already queued when the screen moved to another agent is dropped.
final class ChatRelay: ConversationListener, @unchecked Sendable {
    private weak var store: ChatStore?
    private let generation: Int

    init(store: ChatStore, generation: Int) {
        self.store = store
        self.generation = generation
    }

    func onChat(view: ChatView) {
        let generation = generation
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.store?.apply(view: view, generation: generation) }
        }
    }
}
