import SwiftUI

/// Whether a fold moves: with Reduce Motion it does not.
@MainActor var foldMoves: Bool { !UIAccessibility.isReduceMotionEnabled }

/// Opens or folds part of a screen. Every fold in the app moves through this, so they all take the same short time. `ended` runs when
/// the move is over, and at once when nothing moves.
@MainActor
func withFold(_ change: () -> Void, ended: @escaping () -> Void = {}) {
    guard foldMoves else {
        change()
        return ended()
    }
    withAnimation(.easeOut(duration: 0.12), change, completion: ended)
}
