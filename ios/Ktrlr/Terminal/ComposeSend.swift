import KtrlrCore

/// Where a composed line goes. `Terminal` is the real one; tests record the calls.
@MainActor
protocol TerminalSink {
    func text(text: String)
    func paste(text: String)
    func key(key: TermKey)
}

extension Terminal: TerminalSink {}

/// What the compose sheet writes to the terminal. A line is typed as text. Several lines are pasted, so a shell with bracketed paste
/// takes them as one block instead of running each at its newline; Enter is a separate key press after the text, and the person can
/// leave it out to edit the line in the program first.
enum ComposeSend {
    enum Step: Equatable {
        case text(String)
        case paste(String)
        case key(TermKey)
    }

    static func steps(for composed: String, enter: Bool) -> [Step] {
        let normalized = composed.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
        var body = Substring(normalized)
        while let last = body.last, last.isNewline { body = body.dropLast() }
        guard !body.isEmpty else { return [] }
        var steps: [Step] = [body.contains("\n") ? .paste(String(body)) : .text(String(body))]
        if enter { steps.append(.key(KeyBarLayout.enter)) }
        return steps
    }

    @MainActor
    static func run(_ steps: [Step], on sink: some TerminalSink) {
        for step in steps {
            switch step {
            case .text(let text): sink.text(text: text)
            case .paste(let text): sink.paste(text: text)
            case .key(let key): sink.key(key: key)
            }
        }
    }
}

/// Reaches the live terminal view from the SwiftUI page that owns the compose sheet.
@MainActor
final class TerminalHandle {
    weak var view: TerminalView?
}
