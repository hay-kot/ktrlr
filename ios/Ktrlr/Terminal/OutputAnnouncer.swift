import Foundation

/// Decides what VoiceOver hears of new terminal output: the lines that appeared since the last frame, at most once per
/// `interval`, so a burst of output does not queue minutes of speech.
struct OutputAnnouncer {
    let interval: TimeInterval
    let maxLines: Int
    private var previous: [String] = []
    private var pending: [String] = []
    private var lastSpoken: Date?

    init(interval: TimeInterval = 1.5, maxLines: Int = 4) {
        self.interval = interval
        self.maxLines = maxLines
    }

    /// Takes the visible lines of a frame. Returns what to speak now, if anything.
    mutating func update(lines: [String], now: Date) -> String? {
        let seen = Set(previous)
        pending += lines.filter { !$0.isEmpty && !seen.contains($0) }
        previous = lines
        return speak(now: now)
    }

    /// Releases text held back by the interval once it has passed.
    mutating func speak(now: Date) -> String? {
        guard !pending.isEmpty else { return nil }
        if let lastSpoken, now.timeIntervalSince(lastSpoken) < interval { return nil }
        let text = pending.suffix(maxLines).joined(separator: ". ")
        pending = []
        lastSpoken = now
        return text
    }

    /// Output that arrived and was not spoken yet.
    var hasPending: Bool { !pending.isEmpty }

    /// Forget what was on screen, as when the person leaves the terminal.
    mutating func reset() {
        previous = []
        pending = []
    }
}
