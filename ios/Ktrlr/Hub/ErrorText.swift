import Foundation
import KtrlrCore

extension Error {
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
