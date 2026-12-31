import { Background, PathBuilder, div } from "gpui-kit";
import { h_flex } from "gpui-base";
import { shell, tint } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;

// The columns every sidebar section draws in (src/ui/section.rs), the Rust ones and these: titles, labels
// and hints start at EDGE, a first-level row at ROW_INSET, each level below one STEP further in, and the
// marks at a row's right end stop at EDGE. Never write an inset of your own.
const SECTION = shell().section;
export const EDGE = SECTION.edge;
export const ROW_INSET = SECTION.row;
export const STEP = SECTION.step;
export const ROW_HEIGHT = SECTION.rowHeight;
export const ROW_GAP = SECTION.rowGap;
export const PART_GAP = SECTION.partGap;
export const LEAF = SECTION.leaf;
const BUTTONS_END = SECTION.buttonsEnd;
const BUTTONS_FADE = SECTION.buttonsFade;
export const COUNT_SLOT = SECTION.countSlot;
// `section::few_rows`: how many of a list's first elements a section keeps in view at its smallest. `labels` says of each
// whether it is a label, which is no row; a folded one stands in for its rows, so it is not listed as a label.
export const FEW_ROWS = SECTION.fewRows;
export const fewOf = labels => {
  let left = FEW_ROWS;
  const third = labels.findIndex(label => !label && --left === 0);
  return third < 0 ? labels.length : third + 1;
};
// Under a section's last row, ROW_GAP mirrored; under an empty section's help line, more room (Hayden, t-cr34cek8).
export const ROWS_END = SECTION.rowsEnd;
export const HINT_END = SECTION.hintEnd;

// `section::label_row`: the box of a machine's or group's label. `spaced`: it follows rows, so it stands apart from them.
export const labelRow = (t, id, spaced) => h_flex().id(id).relative().mt(spaced ? SECTION.labelGap : ROW_GAP).h(SECTION.label)
  .px(EDGE).gap(PART_GAP).flex_none().items_center().text_size(TEXT.detail).text_color(t.dim);
// `section::label_text`: one look per kind, with no count, colour or tile.
export const groupText = (t, text) => div().min_w(0).truncate().font_semibold().text_color(t.muted).child(text);
export const machineText = (t, text) => div().min_w(0).truncate().text_color(t.label).child(text);

// `Tree::stem`: a leaf's L connector. It takes one STEP, so the leaf's icon follows one level in from the name it hangs from.
export const stem = (t, last) => div().relative().w(STEP).h(LEAF).flex_none()
  .child(div().absolute().left(4).top(0).w(1).h(last ? LEAF / 2 : LEAF).bg(t.dim))
  .child(div().absolute().left(4).top(LEAF / 2).w(6).h(1).bg(t.dim));
// A level that a deeper leaf passes: the line of a parent with more leaves to come, or nothing.
export const stemPast = (t, more) => div().relative().w(STEP).h(LEAF).flex_none()
  .when(more, el => el.child(div().absolute().left(4).top(0).w(1).h(LEAF).bg(t.dim)));

// A section with nothing in it says so where its first row would be: the row's
// gap and height, quiet text that wraps. Not a flex row: that would stop
// the wrap. The padding around one 18 px line makes the row's 30 px. `ui::empty_hint` in
// src/ui/mod.rs draws the Rust sections' copy; keep the two in step.
export const emptyHint = (t, id, text) => div().id(id).mt(ROW_GAP).py(6).px(EDGE)
  .text_size(TEXT.body).line_height("18px").text_color(t.dim).child(text);

// `ui::quiet_selection` in src/ui/mod.rs: one tint across the row, the text in its normal colour. Give a row its hover
// fill only when it is not selected, or the pointer would replace the tint.
export const quietSelection = (el, t) => el.bg(t.row_selected).text_color(t.foreground);

// `section::button_fill`: a row button's fill under the pointer.
export const buttonFill = () => tint("foreground", "fill");

// `section::hover_buttons`: a row's button over the end of its title, on the row's own colour with a short fade before it,
// so no letter shows through or beside it. Hidden by opacity, not removed, so hovering never shifts the row.
export const hoverButtons = (t, { shown, selected }, button) => {
  const fill = selected ? t.row_selected_solid : t.row_step_solid;
  const box = PathBuilder.fill().move_to("0%", "0%").line_to("100%", "0%").line_to("100%", "100%").line_to("0%", "100%").close().build();
  const fade = window.paint_path(box, Background.linear_gradient(90, `${fill.slice(0, 7)}00`, fill)).absolute().top(0).left(0).size_full();
  return h_flex().absolute().right(0).top(0).bottom(0).pr(BUTTONS_END).items_center().bg(fill).opacity(shown ? 1 : 0)
    .child(div().absolute().left(-BUTTONS_FADE).top(0).bottom(0).w(BUTTONS_FADE).child(fade))
    .child(button);
};
