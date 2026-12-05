import { div } from "gpui-kit";

// One row shape for every sidebar section, the Rust tree's (`session_row` in
// src/window/session_tree.rs): square, full bleed, 4 px above each row, text
// inset 14 px. Keep the two in step.
export const ROW_GAP = 4;
export const ROW_INSET = 14;
export const ROW_RIGHT = 12;
export const GROUP_HEIGHT = 30;

// `ui::quiet_selection`: a 2 px focus bar on the left edge, the row_step surface and focus text.
export const quietSelection = (el, t) => el.relative().bg(t.row_step).text_color(t.focus)
  .child(div().absolute().left(0).top(0).bottom(0).w(2).bg(t.focus));
