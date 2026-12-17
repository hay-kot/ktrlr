import PhotosUI
import SwiftUI

/// What the composer's round button does. Stop wins only while a turn runs and the box is empty (no text, no files), so a typed
/// follow-up can still go out.
enum ComposerAction: Equatable {
    case send
    case stop

    static func primary(working: Bool, hasText: Bool, hasAttachments: Bool = false) -> ComposerAction {
        working && !hasText && !hasAttachments ? .stop : .send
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
    let pickers: ComposerPickers
    let changing: Bool
    let tray: AttachmentTray
    let pickModel: (_ model: String?, _ effort: String?) -> Void
    let pickMode: (_ mode: String) -> Void
    let send: () -> Void
    let stop: () -> Void
    @FocusState private var focused: Bool
    @State private var showPhotos = false
    @State private var showFiles = false
    @State private var photoSelection: [PhotosPickerItem] = []

    /// Draws the focused card without a focus, for the snapshot test: a hosted view in a unit test never gets the keyboard.
    var alwaysExpanded = false

    private static let buttonSize: CGFloat = 36
    private static let controlsHeight: CGFloat = 48
    private static let chipHeight: CGFloat = 32
    private static let edge: CGFloat = 16
    private static let modelKeeps = 6
    static let thumbSize: CGFloat = 56

    private var hasText: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    private var hasAttachments: Bool { !tray.isEmpty }
    private var action: ComposerAction { .primary(working: working, hasText: hasText, hasAttachments: hasAttachments) }
    private var expanded: Bool { alwaysExpanded || focused || hasText || hasAttachments || tray.loading > 0 }

    private var canAct: Bool {
        switch action {
        case .send: enabled && !sending && (hasText || hasAttachments) && tray.loading == 0
        case .stop: enabled && !stopping
        }
    }

    private var placeholder: String {
        if !enabled { return "Offline" }
        return agent.isEmpty ? "Message" : "Message \(agent)"
    }

    private var corner: CGFloat { expanded ? 28 : 26 }

    var body: some View {
        // One text field in both shapes: swapping views would drop its focus. The round button floats over the card's trailing
        // corner and the controls row reserves its place, so it never changes parent.
        VStack(alignment: .leading, spacing: 0) {
            if hasAttachments || tray.loading > 0 { attachmentRow }
            TextField(placeholder, text: $text, axis: .vertical)
                .lineLimit(1...6)
                .focused($focused)
                .disabled(!enabled)
                .submitLabel(.return)
                .accessibilityIdentifier("chat-composer")
                .foregroundStyle(theme.color("foreground"))
                .frame(minHeight: expanded ? 52 : 0, alignment: .topLeading)
                .padding(.leading, 18)
                .padding(.trailing, expanded ? 18 : 14 + Self.controlsHeight)
                .padding(.top, 16)
                .padding(.bottom, expanded ? 4 : 16)
            if expanded {
                chips
                    .transition(.opacity.combined(with: .offset(y: 8)))
            }
        }
            .frame(maxWidth: .infinity, minHeight: 56, alignment: .leading)
            .overlay(alignment: .bottomTrailing) { primaryButton.padding(expanded ? 6 : 4) }
            .background(theme.color("raised"), in: RoundedRectangle(cornerRadius: corner, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: corner, style: .continuous).stroke(theme.color("panel_border"), lineWidth: 0.5))
            .shadow(color: theme.color("shadow").opacity(0.18), radius: 10, y: 3)
            .opacity(enabled ? 1 : 0.55)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            // The one animation: the card, text area, controls row and round button all follow `expanded` on one timeline, close to
            // the keyboard's own duration, so nothing arrives ahead of the rest.
            .animation(.smooth(duration: 0.3), value: expanded)
            .photosPicker(isPresented: $showPhotos, selection: $photoSelection, matching: .images)
            .onChange(of: photoSelection) { _, picked in
                guard !picked.isEmpty else { return }
                photoSelection = []
                Task { await tray.load(photos: picked) }
            }
            .fileImporter(isPresented: $showFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
                switch result {
                case .success(let urls): Task { await tray.load(files: urls) }
                case .failure(let error): tray.report(error.plainText)
                }
            }
    }

    /// The picked files above the text: a picture for an image, a name for any other file, each with a remove button that is off while
    /// the message goes out. A spinner covers a file being read or uploaded.
    private var attachmentRow: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(tray.items) { item in
                    AttachmentChip(item: item, locked: sending) { tray.remove(item.id) }
                }
                if tray.loading > 0 {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(theme.color("surface"))
                        .frame(width: Self.thumbSize, height: Self.thumbSize)
                        .overlay { ProgressView().controlSize(.small) }
                        .accessibilityLabel("Reading files")
                        .accessibilityIdentifier("chat-attachment-loading")
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 12)
            .padding(.bottom, 2)
        }
        .scrollClipDisabled()
    }

    /// The controls row: + first, then the chips, and room for the round button after them. When the chips are wider than the row the
    /// model's words end in an ellipsis first, down to `modelKeeps` letters, because the mode is the one that says what the agent may
    /// do. Only then do the mode's words shorten too. The menus still list the full names.
    private var chips: some View {
        HStack(spacing: 10) {
            plusButton
            if pickers.showsModel { modelChip }
            if pickers.showsMode { modeChip.layoutPriority(1) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.leading, Self.edge - 10)
        .padding(.trailing, 10 + Self.controlsHeight)
        .frame(height: Self.controlsHeight)
        .padding(.bottom, 6)
        .disabled(!enabled || changing)
        .opacity(changing ? 0.55 : 1)
    }

    private var plusButton: some View {
        Menu {
            Button { showPhotos = true } label: { Label("Photos", systemImage: "photo.on.rectangle") }
                .accessibilityIdentifier("chat-attach-photos")
            Button { showFiles = true } label: { Label("Files", systemImage: "folder") }
                .accessibilityIdentifier("chat-attach-files")
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(theme.color("dim"))
                .frame(width: Self.chipHeight, height: Self.chipHeight)
                .background(theme.color("surface"), in: Circle())
                .frame(width: Self.controlsHeight, height: Self.controlsHeight)
                .contentShape(Rectangle())
        }
        // The circle is smaller than its target: the next chip stands as far from the circle as from the one after it.
        .padding(.trailing, (Self.chipHeight - Self.controlsHeight) / 2)
        .disabled(sending)
        .accessibilityLabel("Attach")
        .accessibilityIdentifier("chat-attach")
    }

    private var modelChip: some View {
        Menu {
            Section {
                ForEach(pickers.models, id: \.value) { model in
                    checked(model.label, on: model.value == pickers.modelValue) {
                        if let value = pickers.modelToSend(model.value) { pickModel(value, nil) }
                    }
                }
            }
            if !pickers.efforts.isEmpty {
                Section("Effort") {
                    ForEach(pickers.efforts, id: \.value) { effort in
                        checked(effort.label, on: effort.value == pickers.effort) {
                            if let value = pickers.effortToSend(effort.value) { pickModel(nil, value) }
                        }
                    }
                }
            }
        } label: {
            chipLabel(pickers.modelLabel, tone: "dim", keeps: Self.modelKeeps)
        }
        .accessibilityLabel("Model")
        .accessibilityValue(pickers.modelLabel)
        .accessibilityIdentifier("chat-model-chip")
    }

    private var modeChip: some View {
        Menu {
            ForEach(pickers.modes, id: \.value) { mode in
                checked(mode.hint.isEmpty ? mode.label : "\(mode.label), \(mode.hint)", on: mode.value == pickers.mode) {
                    if let value = pickers.modeToSend(mode.value) { pickMode(value) }
                }
            }
        } label: {
            chipLabel(pickers.modeLabel, tone: pickers.modeRisky ? "warning" : "dim")
        }
        .accessibilityLabel("Permission mode")
        .accessibilityValue(pickers.modeLabel)
        .accessibilityIdentifier("chat-mode-chip")
    }

    private func checked(_ title: String, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            if on { Label(title, systemImage: "checkmark") } else { Text(title) }
        }
    }

    private func chipLabel(_ words: String, tone: String, keeps: Int? = nil) -> some View {
        HStack(spacing: 6) {
            ZStack(alignment: .leading) {
                // A hidden copy of the shortest form the words may take: it is the floor of the chip's width.
                if let keeps, words.count > keeps + 1 {
                    Text(words.prefix(keeps) + "\u{2026}").lineLimit(1).fixedSize().hidden()
                }
                Text(words).lineLimit(1).truncationMode(.tail)
            }
            Image(systemName: "chevron.down").font(.system(size: 9, weight: .bold)).fixedSize()
        }
        .font(.footnote.weight(.medium))
        .foregroundStyle(theme.color(tone))
        .padding(.horizontal, 14)
        .frame(height: Self.chipHeight)
        .background(theme.color("surface"), in: Capsule())
        .frame(height: Self.controlsHeight)
        .contentShape(Rectangle())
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
        .frame(width: Self.controlsHeight, height: Self.controlsHeight)
        .contentShape(Rectangle())
    }
}

/// One picked file in the composer: its picture or a name, with a button that removes it.
private struct AttachmentChip: View {
    @Environment(\.theme) private var theme
    let item: AttachmentTray.Item
    let locked: Bool
    let remove: () -> Void

    var body: some View {
        content
            .overlay { if item.uploading { busy } }
            .overlay(alignment: .topTrailing) { if !locked { removeButton } }
            .accessibilityElement(children: .combine)
            .accessibilityLabel(item.name)
            .accessibilityIdentifier("chat-attachment")
    }

    @ViewBuilder
    private var content: some View {
        if let thumbnail = item.thumbnail {
            Image(uiImage: thumbnail)
                .resizable()
                .scaledToFill()
                .frame(width: Composer.thumbSize, height: Composer.thumbSize)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        } else {
            HStack(spacing: 6) {
                Image(systemName: item.isImage ? "photo" : "doc").foregroundStyle(theme.color("dim"))
                Text(item.name).lineLimit(1).truncationMode(.middle).frame(maxWidth: 120)
            }
            .font(.footnote)
            .foregroundStyle(theme.color("foreground"))
            .padding(.horizontal, 10)
            .frame(height: Composer.thumbSize)
            .background(theme.color("surface"), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
    }

    private var busy: some View {
        RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(theme.color("background").opacity(0.6))
            .overlay { ProgressView().controlSize(.small) }
    }

    private var removeButton: some View {
        Button(action: remove) {
            Image(systemName: "xmark.circle.fill")
                .font(.system(size: 18))
                .symbolRenderingMode(.palette)
                .foregroundStyle(theme.color("foreground"), theme.color("raised"))
                .contentShape(Rectangle().inset(by: -15))
        }
        .buttonStyle(.plain)
        .offset(x: 6, y: -6)
        .accessibilityLabel("Remove \(item.name)")
        .accessibilityIdentifier("chat-attachment-remove")
    }
}
