import { div } from "gpui-kit";
import { shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;

// One row shape for every sidebar section, the Rust tree's (`session_row` in
// src/window/session_tree.rs): square, full bleed, 4 px above each row, text
// inset 14 px. Keep the two in step.
export const ROW_GAP = 4;
// Under a section's last row, ROW_GAP mirrored; under an empty section's help line, more room
// (tokens::size::SECTION_ROWS_END and SECTION_HINT_END in src/ui/tokens.rs; Hayden, t-cr34cek8).
export const ROWS_END = 4;
export const HINT_END = 8;
export const ROW_INSET = 14;
export const ROW_RIGHT = 12;
export const GROUP_HEIGHT = 30;

// A section with nothing in it says so where its first row would be: the row's
// gap, height and inset, quiet text that wraps. Not a flex row: that would stop
// the wrap. The padding around one 18 px line makes the row's 30 px. `ui::empty_hint` in
// src/ui/mod.rs draws the Rust sections' copy; keep the two in step.
export const emptyHint = (t, id, text) => div().id(id).mt(ROW_GAP).py(6).pl(ROW_INSET).pr(ROW_RIGHT)
  .text_size(TEXT.body).line_height("18px").text_color(t.dim).child(text);

// `ui::quiet_selection`: a 2 px focus bar on the left edge, the row_step surface and focus text.
export const quietSelection = (el, t) => el.relative().bg(t.row_step).text_color(t.focus)
  .child(div().absolute().left(0).top(0).bottom(0).w(2).bg(t.focus));
