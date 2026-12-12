import KtrlrCore

/// What the composer's model and mode chips show and what a pick sends. The words come from the core (the daemon's labels, in the
/// desktop's wording); this decides which chip exists and which picks change anything.
struct ComposerPickers: Equatable {
    var modelLabel = ""
    var modelValue: String?
    var models: [ChatModel] = []
    var efforts: [ChatEffort] = []
    var effort: String?
    var modeLabel = ""
    var modeRisky = false
    var mode: String?
    var modes: [ChatMode] = []

    init() {}

    init(view: ChatView) {
        modelLabel = view.modelLabel
        modelValue = view.modelValue
        models = view.models
        efforts = view.efforts
        effort = view.effort
        modeLabel = view.modeLabel
        modeRisky = view.modeRisky
        mode = view.mode
        modes = view.modes
    }

    /// Only real options: an agent that lists no models (or no modes) has no chip.
    var showsModel: Bool { !models.isEmpty }
    var showsMode: Bool { !modes.isEmpty }

    /// The model to send for a pick, nil when it is already the current one.
    func modelToSend(_ value: String) -> String? {
        value == modelValue ? nil : value
    }

    func effortToSend(_ value: String) -> String? {
        value == effort ? nil : value
    }

    func modeToSend(_ value: String) -> String? {
        value == mode ? nil : value
    }
}
