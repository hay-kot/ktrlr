import Foundation
import KtrlrCore

/// What the stores need of the Rust hub, so tests and previews can use a fake. The UniFFI `Hub` conforms.
protocol HubClient: AnyObject, Sendable {
    func setDeviceName(name: String)
    func snapshot() -> Snapshot
    func asOfMs() -> Int64
    func saveCache()
    func closeCache()
    func link() -> LinkState
    func start() async
    func stop() async
    func refresh() async throws
    func wake()
    func setNetwork(network: NetworkKind) async
    func routeInUse() -> UInt32?
    func connectAndRetry() async -> ConnectOutcome
    func disconnect() async
    func answer(answer: Answer) async throws
    func recheckQuestion(terminal: String) async throws
    func pushList() async throws -> PushPhones
    func pushRegister(device: String, name: String, handle: String, relay: String, key: Data, showQuestion: Bool) async throws
    func pushUnregister(device: String) async throws
    func markSeen(target: PushTarget) async throws
    func unreadNeeds() async throws -> UnreadNeeds
    func openTerminal(address: String, cols: UInt16, rows: UInt16, palette: TermPalette, listener: TerminalListener) async throws -> Terminal
    func openConversation(session: String, agent: String, listener: ConversationListener) async throws -> Conversation
    func newSessionChoices(machine: String) async throws -> NewSessionChoices
    func newSessionDefaultAgent(machine: String, repo: RepoChoice?) async -> String?
    func pastConversations(form: NewSessionForm, query: String) async throws -> PastConversations
    func createSession(form: NewSessionForm) async throws -> CreatedSession
    func createFailure(runId: String) async throws -> String?
    func newTerminalFolders(machine: String) async throws -> NewTerminalFolders
    func startTerminal(machine: String, path: String?) async throws -> StartedTerminal
    func recycleRisk(session: String) async throws -> RecycleRisk
    func runSessionAction(session: String, action: SessionAction) async throws
    func recycleSession(session: String) async throws -> RecycleOutcome
    func renameSession(session: String, name: String) async throws
    func openPart(session: String, part: NewPart) async throws -> String
    func closePart(session: String, part: String) async throws
    func closeTerminal(address: String) async throws
    func renamePart(session: String, part: String, name: String) async throws
    func renameTerminal(machine: String, address: String, name: String) async throws
    func agentsOn(machine: String) async throws -> [AgentChoice]
    func sessionConversations(session: String, agent: String, query: String) async throws -> PastConversations
    func feed(_ inbox: String, listener: FeedListener) -> any OpenFeedProtocol
    func card(_ item: String, listener: CardListener) -> any OpenCardProtocol
    func archiveCard(item: String, archived: Bool) async throws
    func setFeedNotify(inbox: String, notify: String) async throws
    func setFeedCards(inbox: String, cards: String) async throws
    func cardImage(item: String) async throws -> Data
}

extension Hub: HubClient {
    func feed(_ inbox: String, listener: FeedListener) -> any OpenFeedProtocol { openFeed(inbox: inbox, listener: listener) }
    func card(_ item: String, listener: CardListener) -> any OpenCardProtocol { openCard(item: item, listener: listener) }
}
