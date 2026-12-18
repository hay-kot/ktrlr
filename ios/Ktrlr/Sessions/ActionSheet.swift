import KtrlrCore
import SwiftUI

/// The primary button of a sheet's footer.
struct SheetPrimary {
    let title: String
    var isDanger = false
    var isWorking = false
    var isEnabled = true
    let identifier: String
    let run: () -> Void
}

/// The one footer of every sheet: the way out on the left, as wide as its words, and the action on the right.
struct SheetFooter: View {
    @Environment(\.theme) private var theme
    let cancel: String
    var canCancel = true
    let cancelIdentifier: String
    var primary: SheetPrimary?
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Button(action: dismiss) {
                Text(cancel)
                    .foregroundStyle(theme.color("foreground"))
                    .padding(.horizontal, 18)
                    .frame(maxWidth: primary == nil ? .infinity : nil, minHeight: 50)
                    .background(theme.color("raised"), in: shape)
                    .contentShape(shape)
            }
            .buttonStyle(.plain)
            .disabled(!canCancel)
            .opacity(canCancel ? 1 : 0.5)
            .accessibilityIdentifier(cancelIdentifier)
            if let primary {
                let isOn = primary.isEnabled && !primary.isWorking
                let ink = theme.color(primary.isDanger ? "background" : "accent_foreground")
                Button(action: primary.run) {
                    HStack(spacing: 8) {
                        if primary.isWorking { ProgressView().tint(ink) }
                        Text(primary.title).fontWeight(.semibold)
                    }
                    .foregroundStyle(ink)
                    .padding(.horizontal, 12)
                    .frame(maxWidth: .infinity, minHeight: 50)
                    .background(theme.color(primary.isDanger ? "danger" : "accent"), in: shape)
                    .contentShape(shape)
                }
                .buttonStyle(.plain)
                .disabled(!isOn)
                .opacity(isOn || primary.isWorking ? 1 : 0.5)
                .accessibilityIdentifier(primary.identifier)
            }
        }
        .lineLimit(1)
        .minimumScaleFactor(0.7)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(theme.color("section_header"))
        .overlay(alignment: .top) { Hairline() }
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 10, style: .continuous) }
}

/// The top row of a full sheet: a way back when its content changed, the title at the left and the X at the right.
struct SheetTitle: View {
    @Environment(\.theme) private var theme
    let title: String
    var back: (() -> Void)?
    var closeIdentifier = "sheet-close"
    var canClose = true
    let close: () -> Void

    var body: some View {
        HStack(spacing: 0) {
            if let back {
                Button(action: back) { HeaderIcon(symbol: "chevron.left") }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Back")
                    .accessibilityIdentifier("sheet-back")
            }
            Text(title)
                .font(.title3.weight(.semibold))
                .foregroundStyle(theme.color("foreground"))
                .lineLimit(2)
                .minimumScaleFactor(0.8)
                .padding(.leading, back == nil ? 20 : 0)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("sheet-title")
            Button(action: close) { HeaderIcon(symbol: "xmark") }
                .buttonStyle(.plain)
                .accessibilityLabel("Close")
                .accessibilityIdentifier(closeIdentifier)
                .disabled(!canClose)
                .opacity(canClose ? 1 : 0.4)
        }
        .frame(minHeight: 56)
        .padding(.top, 6)
    }
}

/// A small sheet as tall as what it says: a title, the name of what it is about, the words, and the footer.
struct ActionSheet<Content: View>: View {
    @Environment(\.theme) private var theme
    let title: String
    let name: String
    var cancel = "Cancel"
    var canCancel = true
    let cancelIdentifier: String
    var primary: SheetPrimary?
    let dismiss: () -> Void
    @ViewBuilder let content: Content
    @State private var bodyHeight: CGFloat = 160
    @State private var footerHeight: CGFloat = 70

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(title)
                        .font(.title3.weight(.semibold))
                        .foregroundStyle(theme.color("foreground"))
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityIdentifier("sheet-title")
                    if !name.isEmpty { Text(name).foregroundStyle(theme.color("foreground")) }
                }
                content
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 20)
            .padding(.top, 28)
            .padding(.bottom, 20)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { bodyHeight = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SheetFooter(cancel: cancel, canCancel: canCancel, cancelIdentifier: cancelIdentifier, primary: primary, dismiss: dismiss)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { footerHeight = $0 }
        }
        .background(theme.color("background"))
        .presentationDetents([.height(bodyHeight + footerHeight)])
        .presentationDragIndicator(.visible)
        .presentationBackground(theme.color("background"))
    }
}
