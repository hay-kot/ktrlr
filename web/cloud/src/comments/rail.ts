/**
 * Whether a document shows its comments column (Hayden, t-xl8k5h71): only once it has a thread of any state, while
 * a comment on the whole document is being written there, or when the column has something to report (a load
 * error, a link that closed). Otherwise the reader takes the space. A comment on a selection is written in a box
 * that floats over the text, so it does not open the column: the text keeps its place under that box until the
 * thread exists.
 */
export function railShown(state: {
  loaded: boolean;
  threads: number;
  writingOnDocument: boolean;
  notice: boolean;
}): boolean {
  if (state.notice || state.writingOnDocument) return true;
  return state.loaded && state.threads > 0;
}
