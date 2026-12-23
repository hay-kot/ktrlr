import Foundation

/// Something the app is built with, and the licence texts it came with.
struct Licence: Identifiable, Sendable {
    let name: String
    /// The short names of a crate's licences. Empty for the rest, whose text says it.
    fileprivate(set) var kinds: [String]
    fileprivate(set) var text: String
    var id: String { name }

    static let bundled: [Licence] = {
        guard let url = Bundle.main.url(forResource: "THIRD-PARTY-NOTICES", withExtension: "txt"),
            let notices = try? String(contentsOf: url, encoding: .utf8)
        else { return [] }
        return parse(notices)
    }()

    /// Reads what `scripts/notices.ts` writes. A rule starts each section: a Cargo licence ("Name (ID)", an indented line for each crate,
    /// the text), or another component (its name, where it came from, its texts). A crate with two licences is in two sections.
    static func parse(_ notices: String) -> [Licence] {
        var byName: [String: Licence] = [:]
        for lines in sections(notices) {
            let crates = lines.dropFirst().prefix { $0.hasPrefix("  ") }
            guard let title = lines.first else { continue }
            if crates.isEmpty {
                byName[title] = Licence(name: title, kinds: [], text: trimmed(lines.dropFirst()))
                continue
            }
            let kind = title.split(separator: "(").last.map { $0.replacingOccurrences(of: ")", with: "") } ?? title
            let text = trimmed(lines.dropFirst(1 + crates.count))
            for crate in crates {
                let words = crate.split(separator: " ")
                let name = words.prefix(2).joined(separator: " ")
                let source = words.dropFirst(2).joined(separator: " ")
                if byName[name] == nil {
                    byName[name] = Licence(name: name, kinds: [kind], text: source.isEmpty ? text : "\(source)\n\n\(text)")
                } else {
                    if byName[name]?.kinds.contains(kind) == false { byName[name]?.kinds.append(kind) }
                    byName[name]?.text += "\n\n\(text)"
                }
            }
        }
        return byName.values.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// musl's own text has the same rule in it, so a rule starts a section only with a heading after it.
    private static func sections(_ notices: String) -> [[String]] {
        let rule = String(repeating: "-", count: 70)
        var sections: [[String]] = []
        for part in notices.components(separatedBy: "\n\(rule)\n").dropFirst() {
            let lines = part.components(separatedBy: "\n")
            let isCargoLicence = lines.count > 1 && lines[1].hasPrefix("  ")
            let isComponent = lines.count > 3 && lines[3].hasPrefix("--- ")
            if isCargoLicence || isComponent {
                sections.append(lines)
            } else if !sections.isEmpty {
                sections[sections.count - 1] += [rule] + lines
            }
        }
        return sections
    }

    private static func trimmed(_ lines: ArraySlice<String>) -> String {
        lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
