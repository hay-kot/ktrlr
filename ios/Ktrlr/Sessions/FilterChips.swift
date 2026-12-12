import KtrlrCore
import SwiftUI

/// What the Sessions tab shows: everything, what needs you, one lane (a tag), or one machine.
enum SessionChip: Hashable {
    case all
    case needsYou
    case lane(String)
    case machine(String)

    var identifier: String {
        switch self {
        case .all: "chip-all"
        case .needsYou: "chip-needs-you"
        case .lane(let name): "chip-lane-\(name)"
        case .machine(let name): "chip-machine-\(name)"
        }
    }

    var filter: SessionFilter {
        switch self {
        case .all: SessionFilter(statuses: [], tag: nil, machine: nil, repo: nil)
        case .needsYou: SessionFilter(statuses: StatusTable.needsYouWords, tag: nil, machine: nil, repo: nil)
        case .lane(let tag): SessionFilter(statuses: [], tag: tag, machine: nil, repo: nil)
        case .machine(let name): SessionFilter(statuses: [], tag: nil, machine: name, repo: nil)
        }
    }
}

/// The chip row. Needs you only shows when something does, as only real options show.
struct FilterChips: View {
    @Environment(\.theme) private var theme
    let chips: SessionChips
    @Binding var selection: SessionChip

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                chip("All", count: chips.all, value: .all)
                chip("Needs you", count: chips.needsYou, value: .needsYou)
                ForEach(chips.lanes, id: \.name) { lane in
                    chip("lane: \(lane.name)", count: lane.count, value: .lane(lane.name))
                }
                ForEach(chips.machines, id: \.name) { machine in
                    chip(machine.name, count: machine.count, value: .machine(machine.name))
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
        }
    }

    private func chip(_ title: String, count: UInt32, value: SessionChip) -> some View {
        let selected = selection == value
        return Button {
            selection = value
        } label: {
            HStack(spacing: 5) {
                Text(title)
                Text("\(count)").foregroundStyle(selected ? theme.color("accent_foreground").opacity(0.7) : .secondary)
            }
            .font(.subheadline.weight(.medium))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .foregroundStyle(selected ? theme.color("accent_foreground") : Color.primary)
            .background(selected ? theme.color("accent") : Color(.secondarySystemFill), in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(value.identifier)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
