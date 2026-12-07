import { div } from "gpui-kit";
import { shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;

// One row shape for every sidebar section, the Rust tree's (`tree::SIDEBAR` in
// src/ui/tree.rs, used by `session_row` in src/window/session_tree.rs): square, full
// bleed, 30 px, no gap between rows so the guides run unbroken, text inset 16 px.
// Keep the two in step.
// Above a section's first row: 8 px under the header, as under the last row.
export const ROW_TOP = 8;
export const ROW_INSET = 16;
export const ROW_RIGHT = 12;
export const GROUP_HEIGHT = 30;
export const ROW_STEP = shell().row.indent;

// A tree row's indent guides, as `Tree::guides`: a 1 px `guide` line per level above the row,
// the row's full height, in the middle of that level's first column (`Tree::guide_x`). The row
// must be `.relative()`.
export const guides = (t, depth) => Array.from({ length: depth }, (_, level) =>
  div().absolute().top(0).bottom(0).left(Math.floor(ROW_INSET + ROW_STEP * level + shell().icon.row / 2)).w(1).bg(t.guide));

// A section with nothing in it says so where its first row would be: ROW_TOP down, the row's
// height and inset, quiet text that wraps. Not a flex row: that would stop
// the wrap. The padding around one 18 px line makes the row's 30 px. `ui::empty_hint` in
// src/ui/mod.rs draws the Rust sections' copy; keep the two in step.
export const emptyHint = (t, id, text) => div().id(id).mt(ROW_TOP).py(6).pl(ROW_INSET).pr(ROW_RIGHT)
  .text_size(TEXT.body).line_height("18px").text_color(t.dim).child(text);

// `ui::quiet_selection`: a 2 px focus bar on the left edge, the row_step surface and focus text.
export const quietSelection = (el, t) => el.relative().bg(t.row_step).text_color(t.focus)
  .child(div().absolute().left(0).top(0).bottom(0).w(2).bg(t.focus));
