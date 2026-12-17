import KtrlrCore
import SwiftUI

/// The app's home: every chat, session, agent and terminal as one tree in the desktop sidebar's sections. The bar at the bottom holds the
/// filter, what needs the person, the settings and the plus.
struct TrunkScreen: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(\.theme) private var theme
    @State private var filter = ""
    @State private var creating = false
    @State private var startingTerminal = false
    @State private var lifecycle = SessionLifecycle()

    var body: some View {
        content
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.color("section_body"))
            // Rows scroll away under the pinned band, not behind the clock.
            .overlay(alignment: .top) {
                Color.clear.frame(height: 0).background(theme.color("section_header"), ignoresSafeAreaEdges: .top)
            }
            .overlay(alignment: .bottom) {
                if store.hasHub { ConnectionStrip() }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                TrunkBar(filter: $filter, creating: $creating, startingTerminal: $startingTerminal)
                    .allowsHitTesting(lifecycle.renaming == nil)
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
            .onAppear {
                lifecycle.onAdded = { session, part in nav.open(SessionRef(id: session, part: part)) }
            }
            .onChange(of: store.needsYou.isEmpty) { _, isEmpty in
                if isEmpty { nav.onlyNeedsYou = false }
            }
            .onChange(of: filter) { _, text in
                if !text.isEmpty { nav.onlyNeedsYou = false }
            }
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
        let sections = trunk(snapshot: store.snapshot, query: filter)
        if !sections.isEmpty {
            TreeList(sections: sections, filter: filter, lifecycle: lifecycle)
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
    @Environment(TrunkMemory.self) private var memory
    let sections: [TreeSection]
    var filter = ""
    let lifecycle: SessionLifecycle

    var body: some View {
        let look = TreeLook(words: filterWords(query: filter), isFiltered: !filter.isEmpty, seeks: filterSeeks(query: filter), lifecycle: lifecycle)
        List {
            ForEach(sections, id: \.kind) { section in
                let key = "section:\(section.kind.title)"
                // A filter shows what it leaves, whatever was folded before.
                let isOpen = look.isFiltered || !memory.isFolded(key)
                Section {
                    if isOpen {
                        ForEach(section.machines, id: \.name) { machine in
                            MachineBranch(section: section, machine: machine, look: look)
                        }
                    }
                } header: {
                    SectionBand(title: section.kind.title, count: Int(section.count), isOpen: isOpen, toggle: look.isFiltered ? nil : { memory.setFolded(isOpen, key) })
                        // A tap here while a name is edited only saves it.
                        .allowsHitTesting(lifecycle.renaming == nil)
                }
                .listSectionSeparator(.hidden)
            }
        }
        .treeList()
        // The way out of a rename that keeps the old name.
        .scrollDismissesKeyboard(.immediately)
        .opacity(store.isLive ? 1 : 0.55)
        .refreshable { await store.refresh() }
        .accessibilityIdentifier("tree")
    }
}

/// What the filter and the screen mean for every row of the tree.
private struct TreeLook {
    let words: [String]
    let isFiltered: Bool
    /// The filter looks for particular rows, so those in a fold show too.
    let seeks: Bool
    let lifecycle: SessionLifecycle
}

extension SectionKind {
    /// The desktop sidebar's words.
    var title: String {
        switch self {
        case .chats: "Chats"
        case .sessions: "Sessions"
        case .terminals: "Terminals"
        }
    }

    /// What the desktop calls a chat or session that does not run.
    var stoppedWord: String { self == .chats ? "ended" : "stopped" }
}

/// What one machine has in a section.
private struct MachineBranch: View {
    @Environment(DeviceManager.self) private var devices
    @Environment(TrunkMemory.self) private var memory
    @Environment(\.theme) private var theme
    let section: TreeSection
    let machine: TreeMachine
    let look: TreeLook

    var body: some View {
        if section.namesMachines {
            MachineHeading(name: devices.label(of: machine.name), isOffline: machine.offline).treeRow()
        }
        Group {
            ForEach(machine.groups, id: \.id) { group in
                let key = "stopped:\(group.id)"
                let isOpen = look.seeks || !memory.isFolded(key, byDefault: true)
                let toggle = look.seeks ? nil : { memory.setFolded(isOpen, key) }
                let stopped = "\(group.stopped.count) \(section.kind.stoppedWord)"
                if group.running.isEmpty {
                    StoppedRow(place: highlighted(group.label, words: look.words, theme: theme), stopped: stopped, isOpen: isOpen, toggle: toggle)
                        .accessibilityIdentifier("stopped-\(group.label)")
                        .allowsHitTesting(look.lifecycle.renaming == nil)
                        .treeRow()
                } else {
                    Text(highlighted(group.label, words: look.words, theme: theme))
                        .groupHeading(theme)
                        .accessibilityAddTraits(.isHeader)
                        .treeRow()
                    ForEach(group.running, id: \.session.id) { SessionBranch(row: $0, look: look) }
                    if !group.stopped.isEmpty {
                        StoppedRow(stopped: stopped, isOpen: isOpen, toggle: toggle)
                            .accessibilityIdentifier("stopped-\(group.label)")
                            .allowsHitTesting(look.lifecycle.renaming == nil)
                            .treeRow()
                    }
                }
                if isOpen {
                    ForEach(group.stopped, id: \.session.id) { SessionBranch(row: $0, look: look) }
                }
            }
            ForEach(machine.loose, id: \.terminal.address) { LooseRow(row: $0, words: look.words, lifecycle: look.lifecycle) }
        }
        .opacity(machine.offline ? 0.55 : 1)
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
    let look: TreeLook

    /// The icons at the end of a folded session stop here, so a long branch leaves room for the name.
    private static let iconLimit = 4

    private var session: Session { row.session }
    private var isStopped: Bool { session.state == "stopped" }
    private var inset: CGFloat { isStopped ? TreeInset.stopped : TreeInset.session }

    /// All parts of the session, also those the filter hides.
    private var parts: [TreePart] { look.isFiltered ? sessionParts(session: session, needsYou: []) : row.parts }

    private var isOpen: Bool {
        guard parts.count > 1 else { return false }
        // The filter matched a part: it shows, whatever the fold says.
        return row.parts.count < parts.count || !memory.isFolded(session.id, byDefault: isStopped)
    }

    private var asks: Bool { row.asks && !(isOpen && row.parts.contains(where: \.asks)) }

    var body: some View {
        let isOpen = isOpen
        let target = ActionRow.session(session.id)
        TreeButton(row: target, lifecycle: look.lifecycle, spoken: spoken, identifier: "session-\(session.name)") {
            nav.push(SessionRef(id: session.id))
        } label: {
            HStack(spacing: 8) {
                let font = Font.body.weight(isStopped ? .regular : .medium)
                if look.lifecycle.renaming == target {
                    RenameField(lifecycle: look.lifecycle, font: font)
                } else {
                    Text(highlighted(look.lifecycle.name(of: target, session.name), words: look.words, theme: theme))
                        .font(font)
                        .foregroundStyle(theme.color(isStopped ? "dim" : "foreground"))
                        .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                        .multilineTextAlignment(.leading)
                }
                Spacer(minLength: 8)
                if asks { AskMark() }
                if !isOpen, !isStopped {
                    ForEach(row.parts.prefix(Self.iconLimit), id: \.id) { PartIcon(program: $0.program) }
                }
            }
            .padding(.leading, inset)
            .padding(.trailing, TreeInset.edge)
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) { SessionSwipeAction(session: session, lifecycle: look.lifecycle) }
        .contextMenu {
            if parts.count > 1 {
                Button(isOpen ? "Fold" : "Unfold", systemImage: isOpen ? "chevron.up" : "chevron.down") {
                    withAnimation { memory.setFolded(isOpen, session.id) }
                }
                .accessibilityIdentifier("session-fold")
            }
            AddPartButton(session: session, lifecycle: look.lifecycle)
            SessionActionButtons(session: session, lifecycle: look.lifecycle)
        }
        .treeRow()
        if isOpen {
            ForEach(Array(row.parts.enumerated()), id: \.element.id) { index, part in
                let target = ActionRow.part(session: session.id, part: part.id)
                TreeButton(row: target, lifecycle: look.lifecycle, spoken: part.spoken(position: index + 1, of: row.parts.count, session: session.name),
                           identifier: "part-\(session.name)-\(part.name)") {
                    nav.push(SessionRef(id: session.id, part: part.id))
                } label: {
                    PartRow(part: part, isLast: index == row.parts.count - 1, inset: inset, ink: isStopped ? "dim" : "muted", words: look.words, row: target, lifecycle: look.lifecycle)
                }
                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                    if part.canClose(in: session) { CloseSwipeAction { look.lifecycle.askToClose(part, of: session) } }
                }
                .contextMenu { PartActionButtons(session: session, part: part, lifecycle: look.lifecycle) }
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
    let lifecycle: SessionLifecycle

    var body: some View {
        let target = row.target
        TreeButton(row: target, lifecycle: lifecycle, spoken: [row.name, "terminal", row.asks ? "needs you" : nil].compactMap { $0 }.joined(separator: ", "),
                   identifier: "terminal-\(row.name)") {
            nav.push(LooseTerminalRef(address: row.terminal.address, name: row.name, machine: row.terminal.machine))
        } label: {
            HStack(spacing: 8) {
                if lifecycle.renaming == target {
                    RenameField(lifecycle: lifecycle, font: .body)
                } else {
                    Text(highlighted(lifecycle.name(of: target, row.name), words: words, theme: theme))
                        .font(.body)
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                if row.asks { AskMark() }
                PartIcon(program: "terminal")
            }
            .padding(.leading, TreeInset.session)
            .padding(.trailing, TreeInset.edge)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) { CloseSwipeAction { lifecycle.askToClose(row) } }
        .contextMenu { LooseActionButtons(row: row, lifecycle: lifecycle) }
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
            let groups = groupNeedsYou(items: store.needsYou)
            let namesMachines = groups.contains { $0.machine != "local" }
            ForEach(groups, id: \.machine) { group in
                Section {
                    if namesMachines { MachineHeading(name: devices.label(of: group.machine)).treeRow() }
                    ForEach(group.items, id: \.id) { item in
                        NeedsYouRow(item: item)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 8)
                            .overlay(alignment: .bottom) { Hairline() }
                            .treeRow()
                    }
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

/// The bar at the bottom, in reach of the thumb: the filter over what needs the person, the settings and the plus. While the person types,
/// the second row makes room for what the filter finds.
struct TrunkBar: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(DeviceManager.self) private var devices
    @Environment(\.theme) private var theme
    @Binding var filter: String
    @Binding var creating: Bool
    @Binding var startingTerminal: Bool
    @FocusState private var isTyping: Bool

    private static let target: CGFloat = 48

    var body: some View {
        VStack(spacing: 8) {
            if store.hasHub {
                HStack(spacing: 8) {
                    field
                    filterMenu
                }
            }
            if !isTyping {
                HStack(spacing: 8) {
                    if store.hasHub { needYou } else { Spacer() }
                    settings
                    if store.hasHub { newMenu }
                }
            }
        }
        .font(.body)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(theme.color("section_header"))
        .overlay(alignment: .top) { Hairline() }
    }

    private var field: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass")
                .foregroundStyle(theme.color("muted"))
                .accessibilityHidden(true)
            TextField("Filter", text: $filter, prompt: Text("Filter").foregroundStyle(theme.color("muted")))
                .foregroundStyle(theme.color("foreground"))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.done)
                .focused($isTyping)
                .frame(maxWidth: .infinity, minHeight: Self.target)
                .accessibilityIdentifier("filter")
            if !filter.isEmpty {
                Button { filter = "" } label: {
                    Image(systemName: "xmark.circle.fill")
                        .foregroundStyle(theme.color("muted"))
                        .frame(width: Self.target, height: Self.target)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear the filter")
                .accessibilityIdentifier("filter-clear")
            }
        }
        .padding(.leading, 14)
        .background(theme.color("raised"), in: shape)
        .contentShape(Rectangle())
        .onTapGesture { isTyping = true }
    }

    private var settings: some View {
        Button { nav.push(SettingsPlace.settings) } label: { barIcon("gearshape") }
            .buttonStyle(.plain)
            .accessibilityLabel("Settings")
            .accessibilityIdentifier("settings")
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 10, style: .continuous) }

    private var filterMenu: some View {
        let choices = filterChoices(snapshot: store.snapshot)
        return Menu {
            section("Show", choices.show)
            section("Machines", choices.machines) { devices.label(of: $0) }
            section("Tags", choices.tags)
        } label: {
            barIcon("line.3.horizontal.decrease")
        }
        // Over a button at the bottom a menu turns its order around, and this one has the order of the bands.
        .menuOrder(.fixed)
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
        let words = count == 0 ? "Nothing needs you" : count == 1 ? "1 needs you" : "\(count) need you"
        let isOn = nav.onlyNeedsYou
        let ink = theme.color(isOn ? "accent_foreground" : "foreground")
        return Button {
            nav.onlyNeedsYou.toggle()
            if nav.onlyNeedsYou { filter = "" }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(isOn ? ink : theme.color(count > 0 ? "blocked" : "dim"))
                Text(words)
                    .fontWeight(.semibold)
                    .foregroundStyle(ink)
                    .lineLimit(1)
                    .minimumScaleFactor(0.6)
            }
            // The words have one line beside two buttons, so they stop growing where the icons do.
            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: Self.target)
            .background(theme.color(isOn ? "accent" : "raised"), in: shape)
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
            .font(.title3.weight(.medium))
            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
            .foregroundStyle(theme.color("foreground"))
            .frame(width: Self.target, height: Self.target)
            .background(theme.color("raised"), in: shape)
            .contentShape(Rectangle())
    }
}
