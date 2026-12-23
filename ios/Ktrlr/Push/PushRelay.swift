import Foundation

/// The relay that turns a device token into a handle only it can open.
protocol PushRelaying: Sendable {
    func register(relay: String, token: Data, environment: PushEnvironment) async throws -> String
}

/// Its words are shown to the person, so no case holds a token or a handle.
enum PushRelayError: Error, Equatable {
    case address
    case unreachable
    case busy
    case unavailable
    case refused

    var words: String {
        switch self {
        case .address: "The hub's push relay is not an https address."
        case .unreachable: "Couldn't reach the push relay."
        case .busy: "The push relay is busy. Try again later."
        case .unavailable: "The push relay cannot send to this build."
        case .refused: "The push relay refused this iPhone."
        }
    }
}

struct PushRelayClient: PushRelaying {
    private struct Request: Encodable {
        let token: String
        let environment: String
    }

    private struct Reply: Decodable {
        let handle: String
    }

    /// A redirect could send the token somewhere that the address check never saw.
    private final class NoRedirect: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest) async -> URLRequest? { nil }
    }

    static let deadline: TimeInterval = 10

    static func endpoint(relay: String) -> URL? {
        guard let url = URL(string: relay), let host = url.host(), !host.isEmpty else { return nil }
        var allowed = url.scheme == "https"
        #if DEBUG
        allowed = allowed || (url.scheme == "http" && ["127.0.0.1", "localhost", "::1"].contains(host))
        #endif
        return allowed ? url.appending(path: "register") : nil
    }

    func register(relay: String, token: Data, environment: PushEnvironment) async throws -> String {
        guard let url = Self.endpoint(relay: relay) else { throw PushRelayError.address }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(Request(token: token.map { String(format: "%02x", $0) }.joined(), environment: environment.rawValue))

        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpShouldSetCookies = false
        configuration.httpCookieStorage = nil
        configuration.timeoutIntervalForRequest = Self.deadline
        configuration.timeoutIntervalForResource = Self.deadline
        let session = URLSession(configuration: configuration, delegate: NoRedirect(), delegateQueue: nil)
        defer { session.finishTasksAndInvalidate() }

        guard let (body, response) = try? await session.data(for: request), let status = (response as? HTTPURLResponse)?.statusCode else { throw PushRelayError.unreachable }
        switch status {
        case 200:
            guard let reply = try? JSONDecoder().decode(Reply.self, from: body) else { throw PushRelayError.refused }
            return reply.handle
        case 429: throw PushRelayError.busy
        case 503: throw PushRelayError.unavailable
        case 500...: throw PushRelayError.unreachable
        default: throw PushRelayError.refused
        }
    }
}
