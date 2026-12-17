import KtrlrCore
import SwiftUI

/// Past conversations to go on with, newest first. One that runs now shows where and cannot be picked.
struct PastConversationList<Top: View>: View {
    private enum Load {
        case reading
        case ready(PastConversations)
        case failed(String)
    }

    private struct Ask: Hashable {
        let query: String
        let source: String
        let attempt: Int
    }

    @Environment(\.theme) private var theme
    /// Whose conversations `read` answers: another value reads again.
    let source: String
    let picked: String?
    let read: (String) async throws -> PastConversations
    let pick: (PastChoice) -> Void
    /// The rows over the list.
    @ViewBuilder let top: Top
    @State private var load = Load.reading
    @State private var query = ""
    @State private var attempt = 0

    var body: some View {
        List {
            top
            past
        }
        .themedList()
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search")
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled()
        .navigationTitle("Conversation")
        .navigationBarTitleDisplayMode(.inline)
        .task(id: Ask(query: query, source: source, attempt: attempt)) { await readAgain() }
        .onChange(of: source) { load = .reading }
    }

    @ViewBuilder
    private var past: some View {
        Section {
            switch load {
            case .reading:
                HStack {
                    Text("Reading conversations...").foregroundStyle(theme.color("dim"))
                    Spacer()
                    ProgressView()
                }
            case .failed(let message):
                Text(message)
                    .foregroundStyle(theme.color("danger"))
                    .accessibilityIdentifier("new-session-conversation-error")
                Button("Try again") {
                    load = .reading
                    attempt += 1
                }
            case .ready(let past):
                ForEach(past.conversations, id: \.id) { choice in
                    PastRow(title: choice.title, detail: detail(choice), picked: picked == choice.id) { pick(choice) }
                        .disabled(choice.runningIn != nil)
                        .opacity(choice.runningIn == nil ? 1 : 0.5)
                        .accessibilityIdentifier("new-session-conversation-\(choice.id)")
                }
            }
        } header: {
            if case .ready(let past) = load, !past.agent.isEmpty { Text("Past \(past.agent) conversations") } else { Text("Past conversations") }
        } footer: {
            if case .ready(let past) = load, let note = past.note {
                Text(note).accessibilityIdentifier("new-session-conversation-note")
            }
        }
        .themedRows()
    }

    /// Typing reads once it pauses. The rows read before stay up meanwhile.
    private func readAgain() async {
        if !query.isEmpty {
            try? await Task.sleep(for: .milliseconds(250))
        }
        guard !Task.isCancelled else { return }
        do {
            let past = try await read(query)
            if !Task.isCancelled { load = .ready(past) }
        } catch {
            if !Task.isCancelled { load = .failed(error.plainText) }
        }
    }

    private func detail(_ choice: PastChoice) -> String {
        if let session = choice.runningIn { return "Runs now in \(session)" }
        var parts: [String] = []
        if choice.updatedMs > 0 {
            parts.append(Date(timeIntervalSince1970: Double(choice.updatedMs) / 1000).formatted(.relative(presentation: .numeric, unitsStyle: .abbreviated)))
        }
        if let turns = choice.turns { parts.append(turns == 1 ? "1 message" : "\(turns) messages") }
        if let branch = choice.branch { parts.append(branch) }
        return parts.joined(separator: " · ")
    }
}

private struct PastRow: View {
    @Environment(\.theme) private var theme
    let title: String
    let detail: String
    let picked: Bool
    let pick: () -> Void

    var body: some View {
        Button(action: pick) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .foregroundStyle(theme.color("foreground"))
                        .lineLimit(2)
                    if !detail.isEmpty {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(theme.color("dim"))
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                Spacer()
                if picked { Image(systemName: "checkmark").foregroundStyle(.tint) }
            }
            .contentShape(Rectangle())
        }
    }
}

/// What a new session goes on with: the conversations of the picked agent in the picked repository or workspace, or none.
struct PastConversationPicker: View {
    @Environment(\.dismiss) private var dismiss
    @Bindable var model: NewSessionModel

    var body: some View {
        PastConversationList(source: "", picked: model.resume?.id, read: model.pastConversations(query:)) { take($0) } top: {
            Section {
                PastRow(title: "New conversation", detail: "Start fresh", picked: model.resume == nil) { take(nil) }
                    .accessibilityIdentifier("new-session-conversation-new")
            }
            .themedRows()
        }
    }

    private func take(_ choice: PastChoice?) {
        model.resume = choice
        dismiss()
    }
}
