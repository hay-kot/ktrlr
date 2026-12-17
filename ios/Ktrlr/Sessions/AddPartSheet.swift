import KtrlrCore
import SwiftUI

/// A new agent or terminal in a session. It starts in the session's checkout, so there is nothing to ask: a tap on a row starts it.
struct AddPartSheet: View {
    @Environment(HubStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @Environment(\.theme) private var theme
    let session: Session
    let lifecycle: SessionLifecycle
    /// Gets the id of the part that started.
    let started: (String) -> Void
    @State private var agents: [AgentChoice]?
    @State private var agentsError: String?
    @State private var starting: NewPart?
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            List {
                if takesNewAgent(session: session) { agentSection }
                Section {
                    row("New terminal", detail: place, program: "terminal", part: .terminal)
                        .accessibilityIdentifier("add-terminal")
                } header: {
                    Text("Terminal")
                } footer: {
                    if let failure {
                        Text(failure)
                            .foregroundStyle(theme.color("danger"))
                            .accessibilityIdentifier("add-error")
                    } else if !store.canWrite {
                        Text("The hub is not connected.")
                    }
                }
                .themedRows()
            }
            .disabled(starting != nil || !store.canWrite)
            .themedList()
            .navigationTitle("Add to this session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.accessibilityIdentifier("add-cancel")
                }
            }
        }
        .presentationDetents([.medium, .large])
        .task { await readAgents() }
    }

    private var place: String { session.kind == "chat" ? "In the chat's workspace" : "In this session's checkout" }

    private var agentSection: some View {
        Section {
            ForEach(agents ?? [], id: \.command) { agent in
                row(agent.name, program: agent.command, part: .agent(agent: agent.command, resume: nil))
                    .accessibilityIdentifier("add-agent-\(agent.command)")
            }
            if agents == nil, agentsError == nil {
                HStack {
                    Text("Reading agents...").foregroundStyle(theme.color("dim"))
                    Spacer()
                    ProgressView()
                }
            }
            if let agents, !agents.isEmpty {
                NavigationLink {
                    ResumeList(session: session, agents: agents, failure: failure) { start($0) }
                } label: {
                    HStack(spacing: 12) {
                        RowIcon(name: "clock.arrow.circlepath")
                        Text("Resume a past conversation").foregroundStyle(theme.color("foreground"))
                    }
                }
                .accessibilityIdentifier("add-resume")
            }
        } header: {
            Text("Agent")
        } footer: {
            let machine = machineLabel(machine: session.machine)
            if let agentsError {
                Text("Could not check the agents installed on \(machine): \(agentsError)")
            } else if agents?.isEmpty == true {
                Text("No known agent is installed on \(machine).")
            }
        }
        .themedRows()
    }

    private func row(_ title: String, detail: String? = nil, program: String, part: NewPart) -> some View {
        Button { start(part) } label: {
            HStack(spacing: 12) {
                PartIcon(program: program)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).foregroundStyle(theme.color("foreground"))
                    if let detail {
                        Text(detail).font(.caption).foregroundStyle(theme.color("dim"))
                    }
                }
                Spacer()
                if starting == part { ProgressView() }
            }
            .contentShape(Rectangle())
        }
    }

    private func readAgents() async {
        guard takesNewAgent(session: session) else { return }
        do {
            agents = try await store.agents(on: session.machine)
        } catch {
            agentsError = error.plainText
        }
    }

    private func start(_ part: NewPart) {
        guard starting == nil else { return }
        starting = part
        failure = nil
        Task {
            do {
                started(try await lifecycle.add(part, to: session, store: store))
            } catch {
                failure = error.actionText
            }
            starting = nil
        }
    }
}

/// The past conversations of one agent that the session can go on with.
private struct ResumeList: View {
    @Environment(HubStore.self) private var store
    @Environment(\.theme) private var theme
    let session: Session
    let agents: [AgentChoice]
    let failure: String?
    let start: (NewPart) -> Void
    @State private var agent = ""

    private var chosen: String { agent.isEmpty ? agents[0].command : agent }

    var body: some View {
        PastConversationList(source: chosen, picked: nil) { query in
            try await store.pastConversations(in: session.id, agent: chosen, query: query)
        } pick: { choice in
            start(.agent(agent: chosen, resume: choice.id))
        } top: {
            if agents.count > 1 || failure != nil {
                Section {
                    if agents.count > 1 {
                        Picker("Agent", selection: Binding(get: { chosen }, set: { agent = $0 })) {
                            ForEach(agents, id: \.command) { Text($0.name).tag($0.command) }
                        }
                        .accessibilityIdentifier("resume-agent")
                    }
                } footer: {
                    if let failure { Text(failure).foregroundStyle(theme.color("danger")) }
                }
                .themedRows()
            }
        }
    }
}
