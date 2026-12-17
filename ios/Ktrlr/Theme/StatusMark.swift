import SwiftUI

extension StatusTable {
    /// What an agent's status word from the daemon shows as; nil for no status or a word the table does not know.
    static func agentEntry(_ word: String?) -> StatusEntry? {
        word.flatMap { agentWords[$0] }.flatMap { agent[$0] }
    }

    /// A machine's link state word from `machine.list` as the link status it shows. Offline has the danger colour here and not the
    /// table's grey: Hayden wants a machine's state clear at a glance on the phone, and amber means that something needs you.
    static func linkEntry(_ word: String) -> StatusEntry {
        let shown = linkWords[word] ?? "offline"
        guard shown != "offline", let entry = link[shown] else {
            return StatusEntry(word: "offline", token: "danger", label: link["offline"]?.label ?? "Offline", tone: nil, rank: nil)
        }
        return entry
    }
}

/// A status as a shape as well as a colour. The colour comes from the status table's token; only the shape is chosen here.
struct StatusMark: View {
    @Environment(\.theme) private var theme
    let entry: StatusEntry?
    var size: CGFloat = 16

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size))
            .foregroundStyle(theme.color(entry?.token ?? "unknown"))
            .frame(width: size + 6)
            .accessibilityHidden(true)
    }

    private var symbol: String {
        switch entry?.word {
        case "blocked": "exclamationmark.triangle.fill"
        case "working": "circle.dashed"
        case "done": "checkmark.circle.fill"
        case "idle": "moon.fill"
        case "connected": "circle.fill"
        case "connecting": "arrow.triangle.2.circlepath"
        case "offline": "wifi.slash"
        default: "circle"
        }
    }
}
