import KtrlrCore
import XCTest

@testable import Ktrlr

/// A conversation that runs `onSend` inside `send`, so a test can change the screen while the message is on its way.
private final class FakeConversation: ConversationProtocol, @unchecked Sendable {
    let shown: ChatView
    var sent: [String] = []
    var onSend: (() async -> Void)?

    init(view: ChatView) { shown = view }

    func attach(name: String, bytes: Data) async throws -> String { "/mac/\(name)" }
    func close() {}
    func reload() async throws {}
    func runInTerminal(command: String) async throws {}
    func send(text: String, attachments: [String]) async throws {
        sent.append(text)
        await onSend?()
    }
    func setMode(mode: String) async throws {}
    func setModel(model: String?, effort: String?) async throws {}
    func showEarlier() {}
    func stop() async throws {}
    func view() -> ChatView { shown }
}

@MainActor
final class ChatStoreTests: XCTestCase {
    private func liveStore() async -> HubStore {
        let hub = FakeHub()
        let store = hub.makeStore()
        store.start()
        await flush()
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        return store
    }

    private func chatView(agent: String) -> ChatView {
        ChatView(
            turns: [], earlier: 0, inChatView: true, agent: agent, model: nil, modelLabel: "", modelValue: nil, models: [], efforts: [], effort: nil, modeLabel: "", modeRisky: false, mode: nil,
            modes: [], status: .idle, activity: nil, turnStartedMs: nil, error: nil, ask: nil, commands: [])
    }

    func testAPushThatWasQueuedForTheAgentLeftBehindNeverShowsUnderTheNewOne() async {
        let hub = await liveStore()
        let chat = ChatStore()
        chat.attach(session: "local/s-1", agent: "claude", hub: hub)
        let claudes = ChatRelay(store: chat, generation: chat.generation)

        chat.attach(session: "local/s-1", agent: "pi", hub: hub)
        claudes.onChat(view: chatView(agent: "claude"))
        await flush()
        XCTAssertNil(chat.view, "the screen moved to pi: claude's late push is dropped")

        let pis = ChatRelay(store: chat, generation: chat.generation)
        pis.onChat(view: chatView(agent: "pi"))
        await flush()
        XCTAssertEqual(chat.view?.agent, "pi")
    }

    func testAttachingTheSameAgentAgainKeepsWhatTheScreenHolds() async {
        let hub = await liveStore()
        let chat = ChatStore()
        chat.attach(session: "local/s-1", agent: "claude", hub: hub)
        let claudes = ChatRelay(store: chat, generation: chat.generation)
        claudes.onChat(view: chatView(agent: "claude"))
        await flush()
        chat.attach(session: "local/s-1", agent: "claude", hub: hub)
        XCTAssertEqual(chat.view?.agent, "claude", "the link came back: the same agent is not reset")
    }

    func testASendThatFinishesAfterTheScreenLeftClearsTheDraftAndTheTray() async {
        let hub = await liveStore()
        let chat = ChatStore()
        chat.attach(session: "local/s-1", agent: "claude", hub: hub)
        let conversation = FakeConversation(view: chatView(agent: "claude"))
        chat.adopt(conversation)
        var sendingAfterClose: Bool?
        conversation.onSend = {
            await MainActor.run {
                chat.close()
                sendingAfterClose = chat.sending
            }
        }
        XCTAssertTrue(chat.tray.add(name: "notes.txt", data: Data("x".utf8)))

        let accepted = await chat.send("hello")

        XCTAssertEqual(conversation.sent, ["hello"])
        XCTAssertTrue(accepted, "the daemon took the message, so the draft must clear")
        XCTAssertTrue(chat.tray.isEmpty, "the sent file must not go out again with the next message")
        XCTAssertEqual(sendingAfterClose, true, "until the send returns, a second send must wait for it")
        XCTAssertFalse(chat.sending, "the send that set the flag clears it when it returns")
    }

    func testPickingAnotherAgentForgetsTheViewTheAnswersAndTheProblemOfTheFirst() async {
        let hub = await liveStore()
        let chat = ChatStore()
        chat.attach(session: "local/s-1", agent: "claude", hub: hub)
        let claudes = ChatRelay(store: chat, generation: chat.generation)
        claudes.onChat(view: chatView(agent: "claude"))
        await flush()
        let ask = ChatAsk(request: "r1", source: .permission, question: "Allow Bash?", options: [])
        await chat.answer(ask, option: NeedsYouOption(label: "Allow", detail: nil, answer: .permission(session: "local/s-1", agent: "claude", request: "r1", allow: true)))
        XCTAssertEqual(chat.answered, ["r1"])

        chat.attach(session: "local/s-1", agent: "pi", hub: hub)
        XCTAssertNil(chat.view)
        XCTAssertTrue(chat.answered.isEmpty)
        XCTAssertNil(chat.problem)
        XCTAssertEqual(chat.agent, "pi")
        XCTAssertEqual(chat.phase, .idle)
    }
}
