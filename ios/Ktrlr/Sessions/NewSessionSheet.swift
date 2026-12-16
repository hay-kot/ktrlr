import KtrlrCore
import SwiftUI

/// Start a session from the phone: a machine, a repository or a workspace, a name, a first prompt and an agent. The sheet stays
/// up while the hub creates the session and hands its id back once it runs.
struct NewSessionSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @AppStorage("newSession.machine") private var lastMachine = ""
    @State private var model: NewSessionModel?
    let started: (String) -> Void

    var body: some View {
        NavigationStack {
            Group {
                if let model {
                    NewSessionFields(model: model)
                } else {
                    ProgressView()
                }
            }
            .navigationTitle("New session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(model?.isBusy == true ? "Close" : "Cancel") { dismiss() }
                        .accessibilityIdentifier("new-session-cancel")
                }
            }
        }
        .task {
            guard model == nil else { return }
            let model = NewSessionModel(store: store, lastMachine: lastMachine.isEmpty ? nil : lastMachine)
            self.model = model
            await model.load()
        }
        .task(id: model?.createdState) { await model?.settle() }
        .onChange(of: model?.phase) { _, phase in
            guard let model, case .started(let id) = phase else { return }
            lastMachine = model.machine
            dismiss()
            started(id)
        }
    }
}

private struct NewSessionFields: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    @Bindable var model: NewSessionModel
    @FocusState private var typing: Bool

    var body: some View {
        Form {
            Section {
                Picker("Kind", selection: $model.mode) {
                    Text("Code").tag(NewSessionMode.code)
                    Text("Chat").tag(NewSessionMode.chat)
                }
                .pickerStyle(.segmented)
                .accessibilityIdentifier("new-session-mode")
                .listRowBackground(Color.clear)
                .listRowInsets(EdgeInsets())
            }
            .disabled(model.isBusy)
            whereSection
            Section {
                LabeledField(title: "Name", text: $model.name, prompt: model.defaultName.isEmpty ? "Name the session" : model.defaultName, kind: .literal, identifier: "new-session-name")
                    .focused($typing)
                TextField("Prompt", text: $model.prompt, prompt: Text(model.mode == .chat ? "What do you want to ask?" : "Describe the task for the agent..."), axis: .vertical)
                    .lineLimit(3...8)
                    .focused($typing)
                    .accessibilityIdentifier("new-session-prompt")
                if model.mode == .code {
                    agentPicker
                }
                NavigationLink {
                    PastConversationPicker(model: model)
                } label: {
                    LabeledContent("Conversation") {
                        Text(model.resume?.title ?? "New")
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
                .disabled(!model.canListPast)
                .accessibilityIdentifier("new-session-conversation")
            } header: {
                Text(model.mode == .chat ? "Chat" : "Session")
            } footer: {
                if model.mode == .code, let note = agentNote { Text(note) }
            }
            .themedRows()
            .disabled(model.isBusy)
            createSection
        }
        .themedList()
        .scrollDismissesKeyboard(.interactively)
    }

    @ViewBuilder
    private var whereSection: some View {
        Section {
            if model.machines.count > 1 {
                Picker("Machine", selection: machine) {
                    ForEach(model.machines, id: \.name) { choice in
                        Text(choice.unavailable.map { "\(choice.label) (\($0))" } ?? choice.label)
                            .tag(choice.name)
                            .selectionDisabled(choice.unavailable != nil)
                    }
                }
                .accessibilityIdentifier("new-session-machine")
            }
            if model.isLoading {
                LabeledContent(model.mode == .chat ? "Workspace" : "Repository") { ProgressView() }
            } else if model.mode == .code {
                NavigationLink {
                    RepoPicker(model: model)
                } label: {
                    LabeledContent("Repository") {
                        Text(model.repo?.label ?? "Pick a repository")
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                .accessibilityIdentifier("new-session-repo")
            } else {
                Picker("Workspace", selection: $model.workspace) {
                    if model.workspace == nil { Text("None").tag(WorkspaceChoice?.none) }
                    ForEach(model.choices?.workspaces ?? [], id: \.id) { workspace in
                        Text(workspace.name)
                            .tag(WorkspaceChoice?.some(workspace))
                            .selectionDisabled(workspace.problem != nil)
                    }
                }
                .accessibilityIdentifier("new-session-workspace")
            }
        } header: {
            Text("Where")
        } footer: {
            if let note = whereNote { Text(note) }
        }
        .themedRows()
        .disabled(model.isBusy)
    }

    private var machine: Binding<String> {
        Binding {
            model.machine
        } set: { name in
            Task { await model.pick(machine: name) }
        }
    }

    private var machineName: String { machineLabel(machine: model.machine) }

    private var whereNote: String? {
        if let error = model.loadError { return "Could not read \(machineName): \(error)" }
        guard let choices = model.choices else { return nil }
        switch model.mode {
        case .code:
            if let error = choices.reposError { return "Could not list repositories on \(machineName): \(error)" }
            return choices.repos.isEmpty ? "\(machineName) lists no repositories yet. Open Repository to type a remote or a path." : nil
        case .chat:
            if let error = choices.workspacesError { return "Could not list workspaces on \(machineName): \(error)" }
            return choices.workspaces.isEmpty ? "\(machineName) has no workspace to chat in. Turn on a plugin that has one on the desktop." : nil
        }
    }

    private var agentPicker: some View {
        Picker("Agent", selection: $model.agent) {
            Text(model.defaultAgent.map { "Default (\($0))" } ?? "Default").tag(String?.none)
            ForEach(model.choices?.agents ?? [], id: \.command) { agent in
                Text(agent.name).tag(String?.some(agent.command))
            }
        }
        .accessibilityIdentifier("new-session-agent")
    }

    private var agentNote: String? {
        guard let choices = model.choices else { return nil }
        if let error = choices.agentsError { return "Could not check the agents installed on \(machineName): \(error)" }
        return choices.agents.isEmpty ? "No known agent is installed on \(machineName). Default uses what its rules name." : nil
    }

    private var createSection: some View {
        Section {
            Button {
                typing = false
                Task { await model.create() }
            } label: {
                HStack {
                    Text(createTitle).fontWeight(.semibold)
                    Spacer()
                    if model.isBusy { ProgressView() }
                }
            }
            .disabled(!model.canCreate)
            .accessibilityIdentifier("new-session-create")
        } footer: {
            status
        }
        .themedRows()
    }

    private var createTitle: String {
        switch model.phase {
        case .sending, .creating: "Creating..."
        case .failed: "Try again"
        default: model.mode == .chat ? "Start chat" : "Create session"
        }
    }

    @ViewBuilder
    private var status: some View {
        switch model.phase {
        case .creating:
            Text("\(machineName) is checking it out and starting its terminals. You can close this: the session shows in Sessions when it is ready.")
                .accessibilityIdentifier("new-session-status")
        case .failed(let message):
            Text(message)
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("new-session-status")
        default:
            if !store.canWrite {
                Text("The hub is not connected.").accessibilityIdentifier("new-session-status")
            } else if case .problem(let message) = model.check {
                Text(message)
                    .foregroundStyle(theme.color("danger"))
                    .accessibilityIdentifier("new-session-status")
            }
        }
    }
}

/// The machine's repositories, most recently used first, with a search box that also takes a remote or a path no row lists.
private struct RepoPicker: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme
    @Bindable var model: NewSessionModel
    @State private var query = ""

    private var repos: [RepoChoice] {
        let all = model.choices?.repos ?? []
        let words = query.trimmingCharacters(in: .whitespaces)
        guard !words.isEmpty else { return all }
        return all.filter { [$0.label, $0.remote, $0.path ?? ""].contains { $0.localizedCaseInsensitiveContains(words) } }
    }

    /// What the person typed as a repository of its own, unless a listed one already is that remote or path.
    private var typed: RepoChoice? {
        guard let typed = newSessionTypedRepo(machine: model.machine, text: query) else { return nil }
        let listed = (model.choices?.repos ?? []).contains { ($0.remote == typed.remote && !typed.remote.isEmpty) || ($0.path == typed.path && typed.path != nil) }
        return listed ? nil : typed
    }

    var body: some View {
        List {
            Section {
                ForEach(repos, id: \.self) { repo in
                    row(repo, title: repo.label, detail: repo.path ?? repo.remote)
                }
                if let typed {
                    row(typed, title: "Use \(typed.label)", detail: typed.path == nil ? "Clone this remote" : "Use this folder as it is")
                        .accessibilityIdentifier("new-session-repo-typed")
                }
            } footer: {
                if repos.isEmpty && typed == nil {
                    Text(query.isEmpty ? "No repositories yet. Type a remote or a path." : "Nothing matches. Type a whole remote or a path to use it.")
                }
            }
            .themedRows()
        }
        .themedList()
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search, or type a remote")
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .navigationTitle("Repository")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func row(_ repo: RepoChoice, title: String, detail: String) -> some View {
        Button {
            model.repo = repo
            dismiss()
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).foregroundStyle(theme.color("foreground"))
                    if !detail.isEmpty, detail != title {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(theme.color("dim"))
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer()
                if repo == model.repo { Image(systemName: "checkmark").foregroundStyle(.tint) }
            }
            .contentShape(Rectangle())
        }
        .accessibilityIdentifier("new-session-repo-\(repo.label)")
    }
}
