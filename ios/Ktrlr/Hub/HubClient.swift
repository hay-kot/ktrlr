import KtrlrCore

/// What the stores need of the Rust hub, so tests and previews can use a fake. The UniFFI `Hub` conforms.
protocol HubClient: AnyObject, Sendable {
    func snapshot() -> Snapshot
    func link() -> LinkState
    func start() async
    func stop() async
    func refresh() async throws
    func wake()
    func setNetwork(network: NetworkKind) async
    func routeInUse() -> UInt32?
    func connect() async -> ConnectOutcome
    func disconnect() async
    func answer(answer: Answer) async throws
    func openTerminal(address: String, cols: UInt16, rows: UInt16, palette: TermPalette, listener: TerminalListener) async throws -> Terminal
    func openConversation(session: String, listener: ConversationListener) async throws -> Conversation
}

extension Hub: HubClient {}
