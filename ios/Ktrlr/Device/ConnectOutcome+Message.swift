import KtrlrCore

extension ConnectOutcome {
    /// What the person reads when the hub could not be reached or would not let the phone in. `connected` and the two host key
    /// outcomes have screens of their own.
    var userMessage: String {
        switch self {
        case .connected: "Connected."
        case .hostKeyUnknown: "The hub's host key is not trusted yet."
        case .hostKeyChanged: "The hub's host key changed. Connecting is blocked."
        case .keyRefused: "The hub does not know this iPhone's key yet. Add the key to the hub's authorized_keys, then try again."
        case .incompatible(let message): "The hub answered, but ktrl is not usable there: \(message)"
        case .unreachable(let step, let message): "\(step.failureText). \(message)"
        }
    }
}

extension ConnectStep {
    var failureText: String {
        switch self {
        case .resolve: "The host name did not resolve"
        case .tcp: "Nothing answered on that host and port"
        case .handshake: "The ssh handshake failed"
        case .auth: "The login failed"
        case .exec: "The hub would not start ktrl"
        case .hello: "ktrl on the hub did not answer"
        case .route: "Nothing to dial here"
        }
    }
}
