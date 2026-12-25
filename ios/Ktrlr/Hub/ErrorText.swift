import Foundation
import KtrlrCore

extension Error {
    /// `plainText` for an action that failed, with what is known of whether it happened.
    var actionText: String {
        guard case .Failed(let kind, let message)? = self as? HubError else { return plainText }
        return actionFailure(kind: kind, message: message)
    }

    /// What a person reads when a stop came before the session ran.
    var stoppedTooEarly: String? {
        guard case .Failed(let kind, let message)? = self as? HubError else { return nil }
        return KtrlrCore.stoppedTooEarly(kind: kind, message: message)
    }

    /// The call went out and got no answer.
    var mayHaveHappened: Bool {
        guard case .Failed(let kind, _)? = self as? HubError else { return false }
        return kind == "unanswered"
    }

    /// What a person reads for a failure. UniFFI fills `localizedDescription` of its error enums with a debug dump
    /// (`KtrlrCore.HubError.Failed(kind: ...)`), so the message is taken from the case instead.
    var plainText: String {
        switch self {
        case let error as HubError:
            switch error {
            case .Failed(_, let message): return message
            }
        case let error as PairingError:
            switch error {
            case .NotAPairingCode(let message), .Unreadable(let message), .TooNew(let message): return message
            }
        default:
            return localizedDescription
        }
    }
}
