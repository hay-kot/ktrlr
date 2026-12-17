import KtrlrCore
import SwiftUI

/// The app's home: every machine, repository, session, agent and terminal as one tree, with the filter, what needs the person and the plus
/// in the bar at the bottom.
struct TrunkScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @State private var filter = ""
    @State private var creating = false
    @State private var startingTerminal = false
    @State private var lifecycle = SessionLifecycle()

    var body: some View {
        VStack(spacing: 0) {
            titleRow
            content.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.color("section_body"))
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if store.hasHub {
                VStack(spacing: 0) {
                    ConnectionStrip()
                    TrunkBar(filter: $filter, creating: $creating, startingTerminal: $startingTerminal)
                }
                .background(theme.color("section_header"))
            }
        }
        .navigationTitle("ktrlr")
        .noNavigationBar()
        .sheet(isPresented: $creating) {
            NewSessionSheet { nav.open(session: $0) }
        }
        .sheet(isPresented: $startingTerminal) {
            NewTerminalSheet { nav.open(terminal: LooseTerminalRef(address: $0.address, name: $0.name, machine: $0.address.machinePart)) }
        }
        .sessionLifecycle(lifecycle)
        .onChange(of: store.needsYou.isEmpty) { _, isEmpty in
            if isEmpty { nav.onlyNeedsYou = false }
        }
        .onChange(of: filter) { _, text in
            if !text.isEmpty { nav.onlyNeedsYou = false }
        }
    }

    private var titleRow: some View {
        HStack {
            Text("ktrlr")
                .font(.title3.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .accessibilityAddTraits(.isHeader)
            Spacer()
            Button {
                nav.push(SettingsPlace.settings)
            } label: {
                Image(systemName: "gearshape")
                    .foregroundStyle(theme.color("muted"))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Settings")
            .accessibilityIdentifier("settings")
        }
        .padding(.leading, 16)
        .padding(.trailing, 4)
        .background(theme.color("section_header"))
        .overlay(alignment: .bottom) { Hairline() }
    }

    @ViewBuilder
    private var content: some View {
        if !store.hasHub {
            NoDevice(reason: "Add a device to see its sessions.")
        } else if !store.hasData {
            HubNoData()
        } else if nav.onlyNeedsYou {
            NeedsYouList()
        } else {
            tree
        }
    }

    @ViewBuilder
    private var tree: some View {
        let machines = trunk(snapshot: store.snapshot, query: filter)
        if !machines.isEmpty {
            TreeList(machines: machines, words: filterWords(query: filter), isFiltered: !filter.isEmpty, lifecycle: lifecycle)
        } else if filter.isEmpty {
            ContentUnavailableView {
                Label("No sessions yet", systemImage: "terminal")
            } description: {
                Text("Start one here or on the computer.")
            } actions: {
                Button("New session") { creating = true }
                    .disabled(!store.canWrite)
            }
        } else {
            ContentUnavailableView {
                Label("Nothing matches", systemImage: "line.3.horizontal.decrease")
            } description: {
                Text("No session, agent or terminal matches \u{201c}\(filter)\u{201d}.")
            } actions: {
                Button("Clear the filter") { filter = "" }
                    .accessibilityIdentifier("filter-clear-all")
            }
        }
    }
}

extension String {
    /// The machine of an address or id: `box` of `box/t7`.
    var machinePart: String { split(separator: "/").first.map(String.init) ?? self }
}

struct TreeList: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    let machines: [TreeMachine]
    var words: [String] = []
    var isFiltered = false
    let lifecycle: SessionLifecycle

    var body: some View {
        List {
            ForEach(machines, id: \.name) { machine in
                Section {
                    ForEach(machine.groups, id: \.id) { group in
                        Text(highlighted(group.label, words: words, theme: theme))
                            .font(.footnote.weight(.medium))
                            .foregroundStyle(theme.color("muted"))
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .padding(.horizontal, 16)
                            .padding(.top, 12)
                            .padding(.bottom, 2)
                            .accessibilityAddTraits(.isHeader)
                            .treeRow()
                        ForEach(group.sessions, id: \.session.id) { row in
                            SessionBranch(row: row, words: words, isFiltered: isFiltered, lifecycle: lifecycle)
                        }
                        ForEach(group.loose, id: \.terminal.address) { LooseRow(row: $0, words: words) }
                    }
                    .opacity(machine.offline ? 0.55 : 1)
                } header: {
                    MachineBand(name: devices.label(of: machine.name), isOffline: machine.offline)
                }
                .listSectionSeparator(.hidden)
            }
        }
        .treeList()
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .accessibilityIdentifier("tree")
    }
}

/// A session and, while its branch is open, its parts. A session with one part is one row with that part's icon at its end.
private struct SessionBranch: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(TrunkMemory.self) private var memory
    @Environment(\.theme) private var theme
    @Environment(\.dynamicTypeSize) private var typeSize
    let row: TreeSession
    let words: [String]
    let isFiltered: Bool
    let lifecycle: SessionLifecycle

    /// The icons at the end of a folded session stop here, so a long branch leaves room for the name.
    private static let iconLimit = 4

    private var session: Session { row.session }
    private var isStopped: Bool { session.state == "stopped" }

    /// All parts of the session, also those the filter hides.
    private var parts: [TreePart] { isFiltered ? sessionParts(session: session, needsYou: []) : row.parts }

    private var isOpen: Bool {
        guard parts.count > 1 else { return false }
        // The filter matched a part: it shows, whatever the fold says.
        return row.parts.count < parts.count || !memory.isFolded(session: session.id, stopped: isStopped)
    }

    private var asks: Bool { row.asks && !(isOpen && row.parts.contains(where: \.asks)) }

    var body: some View {
        let isOpen = isOpen
        Button {
            nav.push(SessionRef(id: session.id))
        } label: {
            HStack(spacing: 8) {
                Text(highlighted(session.name, words: words, theme: theme))
                    .font(.body.weight(.semibold))
                    .foregroundStyle(theme.color("foreground"))
                    .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                    .multilineTextAlignment(.leading)
                Spacer(minLength: 8)
                if asks { AskMark() }
                if !isOpen {
                    ForEach(row.parts.prefix(Self.iconLimit), id: \.id) { PartIcon(program: $0.program) }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .opacity(isStopped ? 0.55 : 1)
        .disabled(!store.canWrite)
        .accessibilityLabel(spoken)
        .accessibilityIdentifier("session-\(session.name)")
        .swipeActions(edge: .trailing, allowsFullSwipe: false) { SessionSwipeAction(session: session, lifecycle: lifecycle) }
        .contextMenu {
            if parts.count > 1 {
                Button(isOpen ? "Fold" : "Unfold", systemImage: isOpen ? "chevron.up" : "chevron.down") {
                    withAnimation { memory.setFolded(isOpen, session: session.id) }
                }
                .accessibilityIdentifier("session-fold")
            }
            SessionActionButtons(session: session, lifecycle: lifecycle)
        }
        .treeRow()
        if isOpen {
            ForEach(Array(row.parts.enumerated()), id: \.element.id) { index, part in
                Button {
                    nav.push(SessionRef(id: session.id, part: part.id))
                } label: {
                    PartRow(part: part, isLast: index == row.parts.count - 1, words: words)
                }
                .buttonStyle(TreeRowStyle())
                .opacity(isStopped ? 0.55 : 1)
                .disabled(!store.canWrite)
                .accessibilityLabel(part.spoken(position: index + 1, of: row.parts.count, session: session.name))
                .accessibilityIdentifier("part-\(session.name)-\(part.name)")
                .treeRow()
            }
        }
    }

    private var spoken: String {
        let count = parts.count
        return [session.name, isStopped ? "stopped" : nil, count > 1 ? "\(count) parts" : row.parts.first?.name, asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", ")
    }
}

/// A terminal that no session owns.
private struct LooseRow: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    let row: TreeLoose
    let words: [String]

    var body: some View {
        Button {
            nav.push(LooseTerminalRef(address: row.terminal.address, name: row.terminal.name, machine: row.terminal.machine))
        } label: {
            HStack(spacing: 8) {
                Text(highlighted(row.terminal.name, words: words, theme: theme))
                    .font(.body)
                    .foregroundStyle(theme.color("foreground"))
                    .lineLimit(1)
                Spacer(minLength: 8)
                if row.asks { AskMark() }
                PartIcon(program: "terminal")
            }
            .padding(.horizontal, 16)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(TreeRowStyle())
        .disabled(!store.canWrite)
        .accessibilityLabel([row.terminal.name, "terminal", row.asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", "))
        .accessibilityIdentifier("terminal-\(row.terminal.name)")
        .treeRow()
    }
}

/// The tree cut down to what needs the person: each question under its machine, newest first.
struct NeedsYouList: View {
    @Environment(HubStore.self) private var store
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme

    var body: some View {
        List {
            ForEach(groupNeedsYou(items: store.needsYou), id: \.machine) { group in
                Section {
                    ForEach(group.items, id: \.id) { item in
                        NeedsYouRow(item: item)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 8)
                            .overlay(alignment: .bottom) { Hairline() }
                            .treeRow()
                    }
                } header: {
                    MachineBand(name: devices.label(of: group.machine))
                }
                .listSectionSeparator(.hidden)
            }
        }
        .treeList()
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .accessibilityIdentifier("needs-you-list")
    }
}

/// The bar at the bottom: the filter, what needs the person, and the plus.
private struct TrunkBar: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var filter: String
    @Binding var creating: Bool
    @Binding var startingTerminal: Bool

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(theme.color("dim"))
                .accessibilityHidden(true)
            TextField("Filter", text: $filter, prompt: Text("Filter").foregroundStyle(theme.color("muted")))
                .foregroundStyle(theme.color("foreground"))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.done)
                .frame(minHeight: 44)
                .padding(.leading, 4)
                .accessibilityIdentifier("filter")
            if filter.isEmpty { filterMenu } else { clear }
            needYou
            newMenu
        }
        .font(.body)
        .padding(.leading, 16)
        .padding(.trailing, 4)
        .padding(.vertical, 4)
    }

    private var clear: some View {
        Button { filter = "" } label: { barIcon("xmark") }
            .buttonStyle(.plain)
            .accessibilityLabel("Clear the filter")
            .accessibilityIdentifier("filter-clear")
    }

    private var filterMenu: some View {
        let choices = filterChoices(snapshot: store.snapshot)
        return Menu {
            section("Show", choices.show)
            section("Machines", choices.machines) { devices.label(of: $0) }
            section("Tags", choices.tags)
        } label: {
            barIcon("line.3.horizontal.decrease")
        }
        .accessibilityLabel("Choose a filter")
        .accessibilityIdentifier("filter-menu")
    }

    @ViewBuilder
    private func section(_ title: String, _ choices: [FilterChoice], name: @escaping (String) -> String = { $0 }) -> some View {
        if !choices.isEmpty {
            Section(title) {
                ForEach(choices, id: \.token) { choice in
                    Button("\(name(choice.label)) \(choice.count)") { filter = choice.token }
                        .accessibilityIdentifier("filter-\(choice.token)")
                }
            }
        }
    }

    private var needYou: some View {
        let count = store.needsYouCount
        let words = count == 1 ? "1 needs you" : "\(count) need you"
        let isOn = nav.onlyNeedsYou
        let ink = theme.color(isOn ? "accent_foreground" : "foreground")
        return Button {
            nav.onlyNeedsYou.toggle()
            if nav.onlyNeedsYou { filter = "" }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.footnote)
                    .foregroundStyle(isOn ? ink : theme.color(count > 0 ? "blocked" : "dim"))
                Text(typeSize.isAccessibilitySize ? "\(count)" : words)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(ink)
                    .lineLimit(1)
                    .fixedSize()
            }
            .padding(.horizontal, 12)
            .frame(minHeight: 44)
            .background(theme.color(isOn ? "accent" : "raised"), in: RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(count == 0)
        .opacity(count == 0 ? 0.55 : 1)
        .accessibilityLabel(words)
        .accessibilityAddTraits(isOn ? .isSelected : [])
        .accessibilityIdentifier("need-you")
    }

    private var newMenu: some View {
        Menu {
            Button("New session", systemImage: "square.stack") { creating = true }
                .accessibilityIdentifier("new-session")
            Button("New terminal", systemImage: "terminal") { startingTerminal = true }
                .accessibilityIdentifier("new-terminal")
        } label: {
            barIcon("plus")
        }
        .disabled(!store.canWrite)
        .accessibilityLabel("New")
        .accessibilityIdentifier("new")
    }

    private func barIcon(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .foregroundStyle(theme.color("muted"))
            .frame(width: 44, height: 44)
            .contentShape(Rectangle())
    }
}
