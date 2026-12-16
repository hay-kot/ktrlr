import KtrlrCore
import SwiftUI

/// Start a plain terminal from the phone: a machine and a folder. The sheet hands the terminal back once its shell runs.
struct NewTerminalSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @AppStorage("newTerminal.machine") private var lastMachine = ""
    @State private var model: NewTerminalModel?
    let started: (StartedTerminal) -> Void

    var body: some View {
        NavigationStack {
            Group {
                if let model {
                    NewTerminalFields(model: model)
                } else {
                    ProgressView()
                }
            }
            .navigationTitle("New terminal")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(model?.isStarting == true)
                        .accessibilityIdentifier("new-terminal-cancel")
                }
            }
        }
        .interactiveDismissDisabled(model?.isStarting == true)
        .task {
            guard model == nil else { return }
            let model = NewTerminalModel(store: store, lastMachine: lastMachine.isEmpty ? nil : lastMachine)
            self.model = model
            await model.load()
        }
        .onChange(of: model?.phase) { _, phase in
            guard let model, case .started(let terminal) = phase else { return }
            lastMachine = model.machine
            dismiss()
            started(terminal)
        }
    }
}

private struct NewTerminalFields: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    @Bindable var model: NewTerminalModel

    var body: some View {
        Form {
            Section {
                if model.machines.count > 1 {
                    Picker("Machine", selection: machine) {
                        ForEach(model.machines, id: \.name) { choice in
                            Text(choice.unavailable.map { "\(choice.label) (\($0))" } ?? choice.label)
                                .tag(choice.name)
                                .selectionDisabled(choice.unavailable != nil)
                        }
                    }
                    .accessibilityIdentifier("new-terminal-machine")
                }
                NavigationLink {
                    FolderPicker(model: model)
                } label: {
                    LabeledContent("Folder") {
                        Text(model.folder.label)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                .accessibilityIdentifier("new-terminal-folder")
            }
            .themedRows()
            .disabled(model.isStarting)
            Section {
                Button {
                    Task { await model.start() }
                } label: {
                    HStack {
                        Text(startTitle).fontWeight(.semibold)
                        Spacer()
                        if model.isStarting { ProgressView() }
                    }
                }
                .disabled(!model.canStart)
                .accessibilityIdentifier("new-terminal-start")
            } footer: {
                status
            }
            .themedRows()
        }
        .themedList()
    }

    private var machine: Binding<String> {
        Binding {
            model.machine
        } set: { name in
            Task { await model.pick(machine: name) }
        }
    }

    private var startTitle: String {
        switch model.phase {
        case .starting: "Starting..."
        case .failed: "Try again"
        default: "Start terminal"
        }
    }

    @ViewBuilder
    private var status: some View {
        if case .failed(let message) = model.phase {
            Text(message)
                .foregroundStyle(theme.color("danger"))
                .accessibilityIdentifier("new-terminal-status")
        } else if !store.canWrite {
            Text("The hub is not connected.").accessibilityIdentifier("new-terminal-status")
        }
    }
}

/// Home and the machine's checkouts, with a search box that also takes a path no row lists.
private struct FolderPicker: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme
    @Bindable var model: NewTerminalModel
    @State private var query = ""

    private var folders: [TerminalFolder] {
        let all = model.folders?.folders ?? [terminalHomeFolder()]
        let words = query.trimmingCharacters(in: .whitespaces)
        guard !words.isEmpty else { return all }
        return all.filter { [$0.label, $0.path ?? ""].contains { $0.localizedCaseInsensitiveContains(words) } }
    }

    private var typed: TerminalFolder? {
        guard let typed = newTerminalTypedFolder(text: query), !folders.contains(where: { $0.path == typed.path }) else { return nil }
        return typed
    }

    var body: some View {
        List {
            Section {
                ForEach(folders, id: \.self) { folder in
                    row(folder, title: folder.label)
                        .accessibilityIdentifier("new-terminal-folder-\(folder.label)")
                }
                if let typed {
                    row(typed, title: "Use \(typed.label)")
                        .accessibilityIdentifier("new-terminal-folder-typed")
                }
                if model.folders == nil, model.loadError == nil {
                    HStack {
                        Text("Reading repositories...").foregroundStyle(theme.color("dim"))
                        Spacer()
                        ProgressView()
                    }
                }
            } footer: {
                if let error = model.loadError {
                    Text("Could not list repositories on \(machineLabel(machine: model.machine)): \(error)")
                } else if folders.isEmpty, typed == nil {
                    Text("Nothing matches. Type a whole path, such as ~/code, to use it.")
                }
            }
            .themedRows()
        }
        .themedList()
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search, or type a path")
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .navigationTitle("Folder")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func row(_ folder: TerminalFolder, title: String) -> some View {
        Button {
            model.folder = folder
            dismiss()
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).foregroundStyle(theme.color("foreground"))
                    if let path = folder.path, path != folder.label {
                        Text(path)
                            .font(.caption)
                            .foregroundStyle(theme.color("dim"))
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer()
                if folder == model.folder { Image(systemName: "checkmark").foregroundStyle(.tint) }
            }
            .contentShape(Rectangle())
        }
    }
}
