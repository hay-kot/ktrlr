import KtrlrCore

/// What the amber mark in a header says: how many questions wait outside the page the person is on, and where a tap leads. The part of a
/// page that shows a question never counts it, so the mark and the page do not say the same thing twice.
struct WaitingRule: Equatable {
    enum Target: Equatable {
        /// The one question waits on another part of the session on screen: the part it names, or nil for the one used last.
        case otherPart(String?)
        /// The one question waits in a session or a terminal that is not on screen.
        case place(QuestionPlace)
        /// Several wait, or the one has no place of its own.
        case needsYou
    }

    let count: Int
    /// Nil while nothing waits.
    let target: Target?

    /// `session` is the session on screen, if any; `isOnScreen` says which questions that page shows.
    init(items: [NeedsYouItem], session: String? = nil, isOnScreen: (NeedsYouItem) -> Bool = { _ in false }) {
        let outside = items.filter { !isOnScreen($0) }
        count = outside.count
        switch outside.count {
        case 0:
            target = nil
        case 1:
            switch QuestionPlace(outside[0]) {
            case .session(let ref)? where ref.id == session: target = .otherPart(ref.part)
            case let place?: target = .place(place)
            case nil: target = .needsYou
            }
        default:
            target = .needsYou
        }
    }
}

extension AppNavigation {
    /// Goes where the mark leads. `otherPart` shows a part of the session already on screen.
    func follow(_ target: WaitingRule.Target?, otherPart: (String?) -> Void = { _ in }) {
        switch target {
        case .otherPart(let part): otherPart(part)
        case .place(let place): open(place)
        case .needsYou: showNeedsYou()
        case nil: break
        }
    }
}
