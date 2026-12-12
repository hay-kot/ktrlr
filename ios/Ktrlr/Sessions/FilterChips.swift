import KtrlrCore
import SwiftUI

/// What the Sessions tab shows: everything, what needs you, or one choice from the Filter menu.
enum SessionChip: Hashable {
    case all
    case needsYou
    case sessions
    case chats
    case terminals
    case lane(String)
    case machine(String)

    var identifier: String {
        switch self {
        case .all: "chip-all"
        case .needsYou: "chip-needs-you"
        case .sessions: "filter-sessions"
        case .chats: "filter-chats"
        case .terminals: "filter-terminals"
        case .lane(let name): "filter-lane-\(name)"
        case .machine(let name): "filter-machine-\(name)"
        }
    }

    /// What the Filter control shows while this choice is active; nil for the choices that have their own chip.
    var filterName: String? {
        switch self {
        case .all, .needsYou: nil
        case .sessions: "Sessions"
        case .chats: "Chats"
        case .terminals: "Terminals"
        case .lane(let name): name
        case .machine(let name): name
        }
    }

    var filter: SessionFilter {
        switch self {
        case .all, .needsYou, .terminals: SessionFilter(statuses: [], tag: nil, machine: nil, repo: nil, kind: nil)
        case .sessions: SessionFilter(statuses: [], tag: nil, machine: nil, repo: nil, kind: "code")
        case .chats: SessionFilter(statuses: [], tag: nil, machine: nil, repo: nil, kind: "chat")
        case .lane(let tag): SessionFilter(statuses: [], tag: tag, machine: nil, repo: nil, kind: nil)
        case .machine(let name): SessionFilter(statuses: [], tag: nil, machine: name, repo: nil, kind: nil)
        }
    }

    /// Whether the loose terminals show under this choice.
    var showsLooseTerminals: Bool {
        switch self {
        case .all, .terminals, .machine: true
        case .needsYou, .sessions, .chats, .lane: false
        }
    }

    /// Whether the session bands show under this choice.
    var showsSessions: Bool {
        self != .terminals
    }

    /// The choice, or All when nothing is left behind it, so the list never sits empty behind a filter nobody can see.
    func available(in chips: SessionChips, terminals: Int) -> SessionChip {
        let present: Bool
        switch self {
        case .all: present = true
        case .needsYou: present = chips.needsYou > 0
        case .sessions: present = chips.code > 0
        case .chats: present = chips.chats > 0
        case .terminals: present = terminals > 0
        case .lane(let name): present = chips.lanes.contains { $0.name == name }
        case .machine(let name): present = chips.machines.contains { $0.name == name }
        }
        return present ? self : .all
    }
}

/// The top row: All, Needs you and the Filter menu. A choice with nothing behind it has no entry in the menu.
struct FilterChips: View {
    @Environment(\.theme) private var theme
    let chips: SessionChips
    let terminals: Int
    @Binding var selection: SessionChip

    var body: some View {
        HStack(spacing: 8) {
            chip("All", count: chips.all, value: .all)
            chip("Needs you", count: chips.needsYou, value: .needsYou)
            filterMenu
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }

    private var filterMenu: some View {
        let active = selection.filterName != nil
        return Menu {
            let kinds: [(String, UInt32, SessionChip)] = [
                ("Sessions", chips.code, .sessions), ("Chats", chips.chats, .chats), ("Terminals", UInt32(terminals), .terminals),
            ].filter { $0.1 > 0 }
            if !kinds.isEmpty {
                Section("Show") {
                    ForEach(kinds, id: \.2) { entry($0.0, count: $0.1, value: $0.2) }
                }
            }
            if !chips.lanes.isEmpty {
                Section("Tags") {
                    ForEach(chips.lanes, id: \.name) { entry($0.name, count: $0.count, value: .lane($0.name)) }
                }
            }
            if !chips.machines.isEmpty {
                Section("Machines") {
                    ForEach(chips.machines, id: \.name) { entry($0.name, count: $0.count, value: .machine($0.name)) }
                }
            }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: "line.3.horizontal.decrease")
                Text(selection.filterName ?? "Filter")
            }
            .font(.subheadline.weight(.medium))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .foregroundStyle(active ? theme.color("accent_foreground") : Color.primary)
            .background(active ? theme.color("accent") : Color(.secondarySystemFill), in: Capsule())
        }
        .accessibilityIdentifier("filter-menu")
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private func entry(_ title: String, count: UInt32, value: SessionChip) -> some View {
        Button {
            selection = value
        } label: {
            if selection == value {
                Label("\(title) \(count)", systemImage: "checkmark")
            } else {
                Text("\(title) \(count)")
            }
        }
        .accessibilityIdentifier(value.identifier)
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
