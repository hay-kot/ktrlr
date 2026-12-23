import SwiftUI

/// The chat's text size as a number of Dynamic Type steps away from the size the person's system setting gives. Every chat font is a
/// text style (`.footnote`, `.system(.caption, design: .monospaced)`), so one `dynamicTypeSize` on the transcript scales markdown, tool
/// rows, code and diffs together, and the system setting still counts.
enum ChatTextSize {
    static let key = "chat.textSizeStep"
    static let range = -3...4

    static func clamp(_ step: Int) -> Int {
        min(max(step, range.lowerBound), range.upperBound)
    }

    /// The step a pinch reaches from the step it began at. A pinch of 1.12 moves one step.
    static func step(from base: Int, magnification: CGFloat) -> Int {
        guard magnification > 0 else { return clamp(base) }
        return clamp(base + Int((log(Double(magnification)) / log(1.12)).rounded()))
    }

    /// Extra space between the lines of running text. It grows with the step because a larger font needs more air to read as comfortably.
    static func lineSpacing(step: Int) -> CGFloat {
        CGFloat(5) + CGFloat(clamp(step)) * 0.75
    }

    /// Space between turns, so a message reads as one block apart from the next.
    static let turnSpacing: CGFloat = 22

    /// How far the end of the content is below the visible area, never negative: an overscroll bounce past the end is not a distance to travel.
    static func distanceToEnd(contentHeight: CGFloat, contentInsetBottom: CGFloat, visibleMaxY: CGFloat) -> CGFloat {
        max(0, contentHeight + contentInsetBottom - visibleMaxY)
    }

    /// `base` moved by `step` sizes, stopping at the smallest and the largest.
    static func size(_ base: DynamicTypeSize, step: Int) -> DynamicTypeSize {
        let all = DynamicTypeSize.allCases
        guard let index = all.firstIndex(of: base) else { return base }
        return all[min(max(index + clamp(step), 0), all.count - 1)]
    }
}

/// Applies the person's chat text size to what it wraps.
struct ChatTextScale: ViewModifier {
    @AppStorage(ChatTextSize.key) private var step = 0
    @Environment(\.dynamicTypeSize) private var system

    func body(content: Content) -> some View {
        content
            .dynamicTypeSize(ChatTextSize.size(system, step: step))
            .lineSpacing(ChatTextSize.lineSpacing(step: step))
    }
}

/// The size controls in the header's menu while a chat is shown. The menu stays open on a step, so several need one visit.
struct ChatTextSizeMenu: View {
    @AppStorage(ChatTextSize.key) private var step = 0

    var body: some View {
        Section("Chat text size") {
            Button("Smaller", systemImage: "textformat.size.smaller") { step = ChatTextSize.clamp(step - 1) }
                .disabled(step <= ChatTextSize.range.lowerBound)
                .accessibilityIdentifier("chat-text-smaller")
            Button("Larger", systemImage: "textformat.size.larger") { step = ChatTextSize.clamp(step + 1) }
                .disabled(step >= ChatTextSize.range.upperBound)
                .accessibilityIdentifier("chat-text-larger")
            Button("Default", systemImage: "arrow.counterclockwise") { step = 0 }
                .disabled(step == 0)
                .accessibilityIdentifier("chat-text-default")
        }
        .menuActionDismissBehavior(.disabled)
        .plainMenuRows()
    }
}

/// A button that copies `text` and shows a checkmark for a moment.
struct CopyButton: View {
    @Environment(\.theme) private var theme
    let text: String
    let id: String
    var alignment: Alignment = .leading
    @State private var copied = false

    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copied = true
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.footnote)
                .foregroundStyle(copied ? theme.color("foreground") : theme.color("dim"))
                .frame(width: 44, height: 32, alignment: alignment)
                // Reaches past its line, which stays low so the copy mark does not push the text apart.
                .contentShape(Rectangle().inset(by: -8))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Copy")
        .accessibilityIdentifier("chat-copy-\(id)")
        .sensoryFeedback(.success, trigger: copied) { _, new in new }
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.5))
            copied = false
        }
    }
}
