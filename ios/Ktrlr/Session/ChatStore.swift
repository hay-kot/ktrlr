import KtrlrCore
import SwiftUI

/// One open conversation: opens it through the hub, keeps the view the Rust core pushes, and sends, stops and answers. The core owns
/// the turns and the status; this holds only what the screen needs between pushes (loading, sending, what went wrong).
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
    let tray = AttachmentTray()
    private var conversation: Conversation?
    private var session: String?
    var sessionID: String? { session }
    private var hub: HubStore?
    private let relay = ChatRelay()

    init() {
        relay.store = self
    }

    func attach(session: String, hub: HubStore) {
        self.session = session
        self.hub = hub
    }

    /// Opens the conversation unless it is open or opening. A failure leaves the phase `failed` and a later call tries again.
    func open() async {
        guard let session, let hub, conversation == nil, phase != .loading else { return }
        phase = .loading
        do {
            let opened = try await hub.openConversation(session: session, listener: relay)
            conversation = opened
            view = opened.view()
            phase = .ready
        } catch HubError.Failed(_, let message) {
            phase = .failed(message)
        } catch {
            phase = .failed(error.plainText)
        }
    }

    func close() {
        conversation?.close()
        conversation = nil
        if phase == .loading || phase == .ready { phase = .idle }
    }

    func retry() async {
        conversation = nil
        phase = .idle
        await open()
    }

    /// Uploads the tray's files, then sends the message with their paths. True when the daemon took it; the turn itself arrives as an
    /// event. A failure keeps the tray (and the paths of the files already up), so the person can send again.
    func send(_ text: String) async -> Bool {
        guard let conversation, !sending else { return false }
        sending = true
        problem = nil
        tray.dismissProblem()
        defer {
            sending = false
            tray.stopUploading()
        }
        do {
            for item in tray.pending {
                tray.setUploading(item.id, true)
                tray.setPath(item.id, try await conversation.attach(name: item.name, bytes: item.data))
            }
            try await conversation.send(text: text, attachments: tray.paths)
            tray.clear()
            return true
        } catch {
            problem = Self.words(error)
            return false
        }
    }

    func stop() async {
        guard let conversation, !stopping else { return }
        stopping = true
        problem = nil
        defer { stopping = false }
        do {
            try await conversation.stop()
        } catch {
            problem = Self.words(error)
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
        changing = true
        problem = nil
        defer { changing = false }
        do {
            try await call()
        } catch {
            problem = Self.words(error)
        }
    }

    /// Moves the agent to its terminal and runs `command` there, for a command only the terminal runs. True when the daemon took it.
    func runInTerminal(_ command: String) async -> Bool {
        guard let conversation, !changing else { return false }
        changing = true
        problem = nil
        defer { changing = false }
        do {
            try await conversation.runInTerminal(command: command)
            return true
        } catch {
            problem = Self.words(error)
            return false
        }
    }

    func showEarlier() {
        conversation?.showEarlier()
    }

    /// Sends one tap of the docked ask. `not_found` and `conflict` mean it was answered elsewhere.
    func answer(_ ask: ChatAsk, option: NeedsYouOption) async {
        guard let answer = option.answer, let hub, answering == nil else { return }
        answering = ask.request
        problem = nil
        defer { answering = nil }
        do {
            try await hub.send(answer: answer)
            answered.insert(ask.request)
        } catch HubError.Failed(let kind, let message) {
            if kind == "not_found" || kind == "conflict" {
                answered.insert(ask.request)
                problem = "Answered elsewhere"
            } else {
                problem = message
            }
        } catch {
            problem = error.plainText
        }
    }

    fileprivate func apply(view: ChatView) {
        self.view = view
        if phase == .ready || conversation != nil { phase = .ready }
        let asking = view.ask?.request
        answered = answered.filter { $0 == asking }
    }

    private static func words(_ error: Error) -> String {
        if case HubError.Failed(_, let message) = error { return message }
        return error.plainText
    }
}

/// Receives the core's pushes on its own threads and hands them to the store on the main queue, in order.
final class ChatRelay: ConversationListener, @unchecked Sendable {
    weak var store: ChatStore?

    func onChat(view: ChatView) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.store?.apply(view: view) }
        }
    }
}
