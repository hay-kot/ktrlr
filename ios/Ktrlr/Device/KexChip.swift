import SwiftUI

/// Whether the ssh key exchange resists a future quantum computer: shown, never required.
struct KexChip: View {
    @Environment(\.theme) private var theme
    let postQuantum: Bool

    var body: some View {
        Text(postQuantum ? "Post-quantum" : "Not post-quantum")
            .font(.caption2.weight(.semibold))
            .foregroundStyle(theme.color(postQuantum ? "alert_tip" : "dim"))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(theme.color(postQuantum ? "alert_tip" : "dim").opacity(0.14), in: Capsule())
            .accessibilityIdentifier("kex-chip")
    }
}
