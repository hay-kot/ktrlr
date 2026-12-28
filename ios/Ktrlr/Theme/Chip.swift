import SwiftUI

/// A short word in a capsule, in the desktop's chip tones: a fill for a label, an outline for a link to something else, and a wash of its
/// colour for a status.
struct Chip: View {
    @Environment(\.theme) private var theme
    let text: String
    var tone: String?

    var body: some View {
        Text(text)
            .font(.caption.weight(.medium))
            .lineLimit(1)
            .foregroundStyle(theme.color(ink ?? (tone == "outline" ? "muted" : "chip_foreground")))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background {
                if let ink {
                    Capsule().fill(theme.color(ink).opacity(0.14))
                } else if tone == "outline" {
                    Capsule().strokeBorder(theme.color("border"))
                } else {
                    Capsule().fill(theme.color("chip"))
                }
            }
    }

    private var ink: String? {
        switch tone {
        case "success": "working"
        case "warm": "blocked"
        case "danger": "danger"
        case "accent": "accent"
        default: nil
        }
    }
}

/// A count that does not ask for anything, such as unread cards.
struct UnreadPill: View {
    @Environment(\.theme) private var theme
    let label: String

    var body: some View {
        Text(label)
            .font(.footnote.weight(.semibold))
            .monospacedDigit()
            .foregroundStyle(theme.color("chip_foreground"))
            .padding(.horizontal, 8)
            .frame(minWidth: 24, minHeight: 24)
            .background(theme.color("chip"), in: Capsule())
            .accessibilityHidden(true)
    }
}
