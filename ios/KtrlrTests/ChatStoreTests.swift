import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class ChatStoreTests: XCTestCase {
    /// The relay hands pushes to the main queue; one more block behind them means they have all run.
    private func flush() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    private func liveStore() async -> HubStore {
        let hub = FakeHub()
        let store = HubStore { listener in
            hub.listener = listener
            return hub
        }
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
