import SwiftUI

/// Covers the whole app while it is locked or not active: no hub data is drawn under it.
struct LockCover: View {
    let lock: AppLock
    @Environment(\.theme) private var theme

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: lock.isLocked ? "lock.fill" : "terminal")
                .font(.system(size: 44))
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            Text(lock.isLocked ? "Ktrlr is locked" : "Ktrlr")
                .font(.title2.weight(.semibold))
            if lock.isLocked {
                Button {
                    Task { await lock.unlock() }
                } label: {
                    Label("Unlock", systemImage: "faceid")
                        .frame(minWidth: 140, minHeight: 28)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(!lock.offersUnlock)
                .accessibilityIdentifier("lock-unlock")
                if let failure = lock.failure {
                    Text(failure)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 32)
                        .accessibilityIdentifier("lock-failure")
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.color("background"))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("lock-cover")
    }
}
