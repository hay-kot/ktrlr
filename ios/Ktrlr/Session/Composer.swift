import SwiftUI

/// What the composer's round button does. Stop wins only while a turn runs and the box is empty, so a typed follow-up can still go out.
enum ComposerAction: Equatable {
    case send
    case stop

    static func primary(working: Bool, hasText: Bool) -> ComposerAction {
        working && !hasText ? .stop : .send
    }
}

/// The message box, a floating pill at rest that grows into a card with a controls row while it has focus or text. It stays in
/// place when the hub is away or a send is on its way: it fades and cannot be used, so nothing moves.
struct Composer: View {
    @Environment(\.theme) private var theme
    @Binding var text: String
    let enabled: Bool
    let sending: Bool
    let working: Bool
    let stopping: Bool
    let agent: String
    let send: () -> Void
    let stop: () -> Void
    @FocusState private var focused: Bool

    private static let buttonSize: CGFloat = 36
    private static let controlsHeight: CGFloat = 44

    private var hasText: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    private var action: ComposerAction { .primary(working: working, hasText: hasText) }
    private var expanded: Bool { focused || hasText }

    private var canAct: Bool {
        switch action {
        case .send: enabled && !sending && hasText
        case .stop: enabled && !stopping
        }
    }

    private var placeholder: String {
        if !enabled { return "Offline" }
        return agent.isEmpty ? "Message" : "Message \(agent)"
    }

    private var corner: CGFloat { expanded ? 26 : 24 }

    var body: some View {
        // One text field in both shapes: swapping views would drop its focus. The round button floats over its trailing corner.
        TextField(placeholder, text: $text, axis: .vertical)
            .lineLimit(1...6)
            .focused($focused)
            .disabled(!enabled)
            .submitLabel(.return)
            .accessibilityIdentifier("chat-composer")
            .foregroundStyle(theme.color("foreground"))
            .padding(.leading, 18)
            .padding(.trailing, expanded ? 18 : 18 + Self.controlsHeight)
            .padding(.top, 14)
            .padding(.bottom, expanded ? 14 + Self.controlsHeight - 8 : 14)
            .frame(maxWidth: .infinity, minHeight: 52, alignment: .leading)
            .overlay(alignment: .bottomTrailing) { primaryButton.padding(expanded ? 8 : 4) }
            .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: corner, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: corner, style: .continuous).stroke(theme.color("panel_border"), lineWidth: 0.5))
            .shadow(color: theme.color("shadow").opacity(0.18), radius: 10, y: 3)
            .animation(.snappy(duration: 0.2), value: expanded)
            .opacity(enabled ? 1 : 0.55)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
    }

    @ViewBuilder
    private var primaryButton: some View {
        switch action {
        case .send:
            Button(action: send) {
                glyph(sending ? nil : "arrow.up", fill: canAct ? "accent" : "surface", ink: canAct ? "accent_foreground" : "dim")
            }
            .buttonStyle(.plain)
            .disabled(!canAct)
            .accessibilityLabel("Send")
            .accessibilityIdentifier("chat-send")
        case .stop:
            Button(action: stop) {
                glyph("stop.fill", fill: "foreground", ink: "background")
            }
            .buttonStyle(.plain)
            .disabled(!canAct)
            .accessibilityLabel("Stop")
            .accessibilityIdentifier("chat-stop")
        }
    }

    private func glyph(_ symbol: String?, fill: String, ink: String) -> some View {
        ZStack {
            Circle().fill(theme.color(fill))
            if let symbol {
                Image(systemName: symbol).font(.system(size: 15, weight: .bold)).foregroundStyle(theme.color(ink))
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(width: Self.buttonSize, height: Self.buttonSize)
        .frame(width: 44, height: 44)
        .contentShape(Rectangle())
    }
}
