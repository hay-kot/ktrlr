import SwiftUI
import UIKit

/// The one row over the questions that offers notifications, until the person answers it.
struct PushOfferRow: View {
    @Environment(\.theme) private var theme
    let push: PushCenter

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            VStack(alignment: .leading, spacing: 0) {
                Text("Get told when an agent needs you")
                    .font(.body)
                    .foregroundStyle(theme.color("foreground"))
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 12)
                Button {
                    Task { await push.turnOn() }
                } label: {
                    Text("Turn on")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(theme.color("accent"))
                        .frame(minWidth: 64, minHeight: 44, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
                .accessibilityIdentifier("push-offer-turn-on")
            }
            Spacer(minLength: 0)
            Button {
                push.dismissOffer()
            } label: {
                HeaderIcon(symbol: "xmark")
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Dismiss")
            .accessibilityIdentifier("push-offer-dismiss")
        }
        .padding(.leading, 16)
        .overlay(alignment: .bottom) { Hairline() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("push-offer")
    }
}

/// Settings > Notifications, for a saved hub.
struct NotificationsSection: View {
    @Environment(HubStore.self) private var store
    @Environment(\.openURL) private var openURL
    @Environment(\.theme) private var theme
    let push: PushCenter
    let hubName: String

    var body: some View {
        Section {
            if let unavailable {
                Text(unavailable)
                    .foregroundStyle(theme.color("muted"))
                    .accessibilityIdentifier("push-unavailable")
            } else if push.permission == .denied {
                Text("iOS does not allow notifications for Ktrlr.")
                    .foregroundStyle(theme.color("muted"))
                    .accessibilityIdentifier("push-denied")
                Button("Open iOS Settings") {
                    if let url = URL(string: UIApplication.openNotificationSettingsURLString) { openURL(url) }
                }
                .accessibilityIdentifier("push-open-settings")
            } else {
                Toggle("Notifications", isOn: Binding(get: { isOn }, set: { on in
                    if on {
                        Task { await push.turnOn() }
                    } else {
                        push.turnOff()
                    }
                }))
                .accessibilityIdentifier("push-enabled")
                Toggle("Show the question", isOn: Binding(get: { push.showQuestion }, set: { push.setShowQuestion($0) }))
                    .disabled(!isOn)
                    .accessibilityIdentifier("push-show-question")
                if let problem = push.problem {
                    Label(problem, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(theme.color("danger"))
                        .accessibilityIdentifier("push-problem")
                    Button("Try again") { push.retry() }
                        .disabled(!store.isLive)
                        .accessibilityIdentifier("push-retry")
                }
            }
        } header: {
            Text("Notifications")
        } footer: {
            if unavailable == nil, push.permission != .denied {
                VStack(alignment: .leading, spacing: 4) {
                    Text(state).accessibilityIdentifier("push-state")
                    Text("Show the question puts its text on the lock screen. The text is encrypted on the way.")
                }
            }
        }
        .themedRows()
    }

    /// A switch that iOS was never asked about delivers nothing, so it reads as off.
    private var isOn: Bool { push.enabled && push.permission != .notDetermined }

    private var unavailable: String? {
        if push.environment == nil { return "This build of Ktrlr has no notifications." }
        return switch push.support {
        case .tooOld: "This hub's ktrl is too old for notifications. Update it there."
        case .off: "This hub has notifications turned off (push.relay in its daemon.json)."
        case .unknown, .ready: nil
        }
    }

    private var state: String {
        if !isOn { return "Off." }
        if push.isRegistered { return "\(hubName) tells this iPhone when something needs you." }
        if !store.isLive { return "Finishes when the hub connects." }
        return push.problem == nil ? "Setting up." : "Not set up."
    }
}
