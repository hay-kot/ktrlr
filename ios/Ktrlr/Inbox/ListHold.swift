import SwiftUI
import UIKit

/// Keeps the rows of a list where they stand when its rows change above them. The list moves its scroll offset by the heights it guessed for
/// the rows off the screen, and cards differ too much in height for that. SwiftUI's own ways to scroll cannot put it right: a
/// `ScrollPosition` does nothing in a `List`, and `scrollTo` goes by the same guesses.
@MainActor
final class ListHold {
    private final class Held {
        let row: String
        let y: CGFloat
        /// Its place among all rows of the list after the change.
        let index: Int?
        var isReported = false

        init(row: String, y: CGFloat, index: Int?) {
            self.row = row
            self.y = y
            self.index = index
        }
    }

    fileprivate weak var finder: UIView?
    /// Where each row was last. A row that leaves under an opened card and comes back in the same place reports no new one.
    private var frames: [String: CGRect] = [:]
    private var onScreen: Set<String> = []
    /// Ends with the change it was made for, or it would undo the next scroll.
    private var held: Held?

    /// Where a row is on the screen now.
    func place(_ row: String, at frame: CGRect) {
        frames[row] = frame
        guard let held, held.row == row, !held.isReported, let list, !Self.isMoved(list) else { return }
        scroll(list, by: frame.minY - held.y)
        // Once here, so that no jump is drawn. `settle` does the rest: a list that lays out again for each correction would never end.
        held.isReported = true
    }

    func comeBack(_ row: String) { onScreen.insert(row) }
    func leave(_ row: String) { onScreen.remove(row) }

    /// Holds the first row under `top` that keeps its place among the others: a card with news moves to the top, and the list must not follow
    /// it. Nothing is held at the start of the list, where a new card shows, nor while the person scrolls, nor when the first row goes and
    /// nothing comes in above, where the next one takes its place. `old` and `new` name every row that comes and goes, cards or not.
    func rowsChange(from old: [String], to new: [String], under top: CGFloat) {
        held = nil
        guard let list, !Self.isMoved(list), list.contentOffset.y > -list.adjustedContentInset.top + 1 else { return }
        let change = new.difference(from: old)
        let gone = Set(change.removals.map { old[$0.offset] })
        let shown = frames.filter { onScreen.contains($0.key) && $0.value.maxY > top }.sorted { $0.value.minY < $1.value.minY }
        guard let (row, frame) = shown.first(where: { !gone.contains($0.key) }), let before = old.firstIndex(of: row), let after = new.firstIndex(of: row),
            shown.first?.key == row || change.insertions.contains(where: { $0.offset < after })
        else { return }
        let held = Held(row: row, y: frame.minY, index: Self.index(of: frame, in: list).map { $0 + after - before })
        self.held = held
        DispatchQueue.main.async { [weak self] in self?.settle(held, passes: 4) }
    }

    /// Puts the row right by its place in the list, which also finds one that the change threw off the screen. Each pass can show rows that
    /// get their height only then, so it looks again, a few times at most.
    private func settle(_ held: Held, passes: Int) {
        guard self.held === held else { return }
        list?.layoutIfNeeded()
        guard passes > 0, let list, !Self.isMoved(list), let index = held.index, let path = Self.path(index, in: list), let row = list.layoutAttributesForItem(at: path),
            scroll(list, by: list.convert(row.frame, to: nil).minY - held.y)
        else {
            self.held = nil
            return
        }
        DispatchQueue.main.async { [weak self] in self?.settle(held, passes: passes - 1) }
    }

    /// The person scrolls.
    private static func isMoved(_ list: UICollectionView) -> Bool { list.isTracking || list.isDecelerating }

    /// Whether the list moved: it does not go past its ends.
    @discardableResult
    private func scroll(_ list: UICollectionView, by distance: CGFloat) -> Bool {
        let end = list.contentSize.height + list.adjustedContentInset.bottom - list.bounds.height
        let y = max(-list.adjustedContentInset.top, min(list.contentOffset.y + distance, end))
        guard abs(y - list.contentOffset.y) > 0.5 else { return false }
        // Not `contentOffset`: this also ends a scroll that the list started by itself for the same change.
        list.setContentOffset(CGPoint(x: list.contentOffset.x, y: y), animated: false)
        return true
    }

    /// The collection view that SwiftUI draws the list with: the nearest one to the view in the list's background.
    private var list: UICollectionView? {
        func inside(_ view: UIView) -> UICollectionView? { (view as? UICollectionView) ?? view.subviews.lazy.compactMap(inside).first }
        return sequence(first: finder, next: { $0?.superview }).lazy.compactMap { $0 }.compactMap(inside).first
    }

    private static func index(of frame: CGRect, in list: UICollectionView) -> Int? {
        let middle = list.convert(CGPoint(x: frame.midX, y: frame.midY), from: nil)
        guard let path = list.indexPathForItem(at: middle) else { return nil }
        return (0..<path.section).reduce(path.item) { $0 + list.numberOfItems(inSection: $1) }
    }

    private static func path(_ index: Int, in list: UICollectionView) -> IndexPath? {
        var rest = index
        for section in 0..<list.numberOfSections {
            let count = list.numberOfItems(inSection: section)
            if rest < count { return IndexPath(item: rest, section: section) }
            rest -= count
        }
        return nil
    }
}

private extension CollectionDifference.Change {
    var offset: Int {
        switch self {
        case .insert(let offset, _, _), .remove(let offset, _, _): offset
        }
    }
}

extension View {
    /// Lets `hold` keep the place of this list.
    func held(by hold: ListHold) -> some View { background(ListFinder(hold: hold)) }
}

private struct ListFinder: UIViewRepresentable {
    let hold: ListHold

    func makeUIView(context: Context) -> UIView {
        let view = UIView()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: UIView, context: Context) { hold.finder = view }
}
