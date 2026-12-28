import Foundation

/// What the policy needs to know about one Needs you item.
struct BannerItem: Equatable, Sendable {
    let id: String
    /// The session it belongs to, nil for a loose terminal, an ask from outside a session and a plugin approval.
    let session: String?
    /// The blocked terminal's address, set for terminal questions.
    let terminal: String?
}

/// What the policy needs to know about one session.
struct BannerSession: Equatable, Sendable {
    let id: String
    let status: String?
    /// The row is the hub's last copy of an offline machine, so its status says nothing about now.
    let stale: Bool
}

/// What the person is looking at.
struct BannerLocation: Equatable, Sendable {
    var onNeedsYou = false
    var session: String?
    var terminal: String?
    /// Moves on each time the person goes to another screen or opens or closes the sidebar.
    var screen = 0
}

struct BannerInput: Equatable, Sendable {
    /// A snapshot the hub pushed over a live link has arrived. Until then the data is the cached copy, which says what was true
    /// when the app last ran and would make every item look new.
    var hasLiveData: Bool
    var items: [BannerItem]
    var sessions: [BannerSession]
    var location: BannerLocation
}

enum BannerKind: Equatable, Sendable {
    case needsYou(itemID: String)
    case finished(sessionID: String)
}

struct BannerEntry: Equatable, Identifiable, Sendable {
    let kind: BannerKind

    var id: String {
        switch kind {
        case .needsYou(let id): "needs:\(id)"
        case .finished(let id): "done:\(id)"
        }
    }

    var isNeedsYou: Bool {
        if case .needsYou = kind { true } else { false }
    }
}

/// When a banner shows. It is the app's view of what is new: the first live snapshot only sets the baseline, every item id it has
/// met is seen for good (while it stays in the list), and an item or a finished turn the person is already looking at never
/// shows. It lives in Swift because the screen the person is on is Swift's to know; the hub's state it reads is already in the
/// snapshot.
///
/// A burst shows once: what comes while a banner shows joins it as "+N more", and when that banner goes, for any reason, the rest
/// goes with it. Needs you keeps every question, so nothing is lost, and the screen is never held for one banner after another.
struct BannerPolicy: Equatable {
    /// More finished turns than this are not worth queuing: the tree has them.
    static let finishedLimit = 3

    /// How long a banner stays. VoiceOver reads the whole banner first, so it gets the longer time.
    static func seconds(for entry: BannerEntry, voiceOver: Bool) -> Double {
        switch (entry.isNeedsYou, voiceOver) {
        case (true, false): 8
        case (true, true): 36
        case (false, false): 4
        case (false, true): 15
        }
    }

    private(set) var queue: [BannerEntry] = []
    private var primed = false
    private var screen = 0
    private var seenItems: Set<String> = []
    private var statuses: [String: String] = [:]

    /// The banner on screen: a question before a finished turn, the oldest first.
    var current: BannerEntry? {
        queue.first { $0.isNeedsYou } ?? queue.first
    }

    /// The questions waiting behind the banner on screen.
    var moreCount: Int {
        guard current?.isNeedsYou == true else { return 0 }
        return queue.filter(\.isNeedsYou).count - 1
    }

    mutating func update(_ input: BannerInput) {
        guard input.hasLiveData else { return }
        let first = !primed
        primed = true

        let itemIDs = Set(input.items.map(\.id))
        let newItems = input.items.filter { !seenItems.contains($0.id) }
        // An item that left may come back as a new question: the id of a terminal question is the terminal's.
        seenItems = itemIDs

        var finished: [String] = []
        for session in input.sessions where !session.stale {
            if let status = session.status {
                if statuses[session.id] == "working", status == "idle" || status == "done" {
                    finished.append(session.id)
                }
                statuses[session.id] = status
            } else {
                statuses[session.id] = nil
            }
        }
        statuses = statuses.filter { id, _ in input.sessions.contains { $0.id == id } }

        let waiting = Set(input.items.compactMap(\.session))
        let moved = input.location.screen != screen
        screen = input.location.screen
        let shown = current?.id
        prune(input: input)
        if moved || (shown != nil && current?.id != shown) { queue.removeAll() }
        if first { return }

        for item in newItems where !Self.looking(at: item, input.location) {
            queue.append(BannerEntry(kind: .needsYou(itemID: item.id)))
        }
        for id in finished where input.location.session != id && !waiting.contains(id) {
            let entry = BannerEntry(kind: .finished(sessionID: id))
            queue.removeAll { $0 == entry }
            queue.append(entry)
        }
        let surplus = queue.filter { !$0.isNeedsYou }.count - Self.finishedLimit
        if surplus > 0 {
            for _ in 0..<surplus {
                if let index = queue.firstIndex(where: { !$0.isNeedsYou }) { queue.remove(at: index) }
            }
        }
    }

    /// The banner on screen takes the rest of its burst with it.
    mutating func dismiss(_ id: String) {
        if id == current?.id { queue.removeAll() } else { queue.removeAll { $0.id == id } }
    }

    mutating func dismissAll() {
        queue.removeAll()
    }

    /// A queued banner goes when its item is gone, or the person went to look at what it is about.
    private mutating func prune(input: BannerInput) {
        queue.removeAll { entry in
            switch entry.kind {
            case .needsYou(let id):
                guard let item = input.items.first(where: { $0.id == id }) else { return true }
                return Self.looking(at: item, input.location)
            case .finished(let id):
                guard let session = input.sessions.first(where: { $0.id == id }) else { return true }
                return input.location.session == id || session.status == "working" || session.status == "blocked"
            }
        }
    }

    static func looking(at item: BannerItem, _ location: BannerLocation) -> Bool {
        if location.onNeedsYou { return true }
        if let session = item.session, session == location.session { return true }
        if let terminal = item.terminal, terminal == location.terminal { return true }
        return false
    }
}
