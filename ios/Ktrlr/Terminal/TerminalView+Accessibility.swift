import KtrlrCore
import UIKit

/// VoiceOver sees the terminal as one element whose value is the visible text, with a rotor that steps through its lines,
/// and hears new output while the terminal has the keyboard.
extension TerminalView {
    func configureAccessibility() {
        isAccessibilityElement = true
        accessibilityIdentifier = "terminal"
        accessibilityLabel = "Terminal"
        accessibilityTraits = .updatesFrequently
        accessibilityCustomRotors = [UIAccessibilityCustomRotor(name: "Lines") { [weak self] predicate in
            self?.lineRotorResult(for: predicate)
        }]
    }

    /// Called when rows changed: refreshes the value, the rotor's lines and the announcement.
    func screenChanged() {
        visibleLines = (0..<grid.rows).map { row in (rows[row] ?? []).map(\.text).joined().trimmingCharacters(in: .whitespaces) }
        accessibilityValue = visibleLines.joined(separator: "\n")
        lineElements = []
        onTextEnd(CGFloat((visibleLines.lastIndex { !$0.isEmpty } ?? -1) + 1) * metrics.cellHeight)
        announceNewOutput()
    }

    private var canAnnounce: Bool {
        UIAccessibility.isVoiceOverRunning && isFirstResponder
    }

    private func announceNewOutput() {
        guard canAnnounce else {
            announcer.reset()
            return
        }
        if let text = announcer.update(lines: visibleLines, now: Date()) { speak(text) }
        scheduleAnnouncementFlush()
    }

    /// Output held back by the interval is spoken once it passes, even when no more output comes.
    private func scheduleAnnouncementFlush() {
        guard announcer.hasPending, announceTask == nil else { return }
        let interval = announcer.interval
        announceTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(interval))
            guard let self, !Task.isCancelled else { return }
            announceTask = nil
            if canAnnounce, let text = announcer.speak(now: Date()) { speak(text) }
        }
    }

    private func speak(_ text: String) {
        let announcement = NSAttributedString(string: text, attributes: [.accessibilitySpeechQueueAnnouncement: true])
        UIAccessibility.post(notification: .announcement, argument: announcement)
    }

    private func elementsForLines() -> [UIAccessibilityElement] {
        if lineElements.count == visibleLines.count, !lineElements.isEmpty { return lineElements }
        lineElements = visibleLines.enumerated().map { row, text in
            let element = UIAccessibilityElement(accessibilityContainer: self)
            element.accessibilityLabel = text.isEmpty ? "blank" : text
            element.accessibilityFrameInContainerSpace = CGRect(x: 0, y: CGFloat(row) * metrics.cellHeight, width: bounds.width, height: metrics.cellHeight)
            return element
        }
        return lineElements
    }

    private func lineRotorResult(for predicate: UIAccessibilityCustomRotorSearchPredicate) -> UIAccessibilityCustomRotorItemResult? {
        let elements = elementsForLines()
        guard !elements.isEmpty else { return nil }
        let forward = predicate.searchDirection == .next
        let current = predicate.currentItem.targetElement.flatMap { target in elements.firstIndex { $0 === target } }
        let next = current.map { forward ? $0 + 1 : $0 - 1 } ?? (forward ? 0 : elements.count - 1)
        guard elements.indices.contains(next) else { return nil }
        return UIAccessibilityCustomRotorItemResult(targetElement: elements[next], targetRange: nil)
    }
}
