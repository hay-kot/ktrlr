// Release notes read like a document: each `###` section as a heading, its
// items as Markdown in the same text view the Drive reader uses, and the
// gate's marker for work with no UI yet ([CLI only], [Backend only],
// [UI coming]) as a quiet chip in front of the item, never as brackets.
import { div, image } from "gpui-kit";
import { v_flex, h_flex, TextView } from "gpui-base";
import { settings, Chip, SectionLabel, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

export function versionHeader(t, note) {
  const [year, month, day] = note.date.split("-");
  const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const date = year && months[Number(month) - 1] && Number(day)
    ? `${months[Number(month) - 1]} ${Number(day)}` : note.date;
  return h_flex().gap(10).items_center()
    .child(div().text_size(TEXT.title).font_semibold().text_color(t.foreground).child(`Ktrlr ${note.version}`))
    .child(div().text_size(TEXT.body).text_color(t.dim).child(date));
}

/** The items in their sections, in the order the notes give the sections. */
function sections(items) {
  const order = [];
  const by = new Map();
  for (const item of items) {
    const name = item.section || "";
    if (!by.has(name)) { by.set(name, []); order.push(name); }
    by.get(name).push(item);
  }
  return order.map(name => [name, by.get(name)]);
}

function item(t, note, it, index, mediaWidth) {
  const id = `rn-${note.version}-${index}`;
  const line = h_flex().items_start().gap(8)
    .child(div().flex_none().mt(1).text_size(TEXT.field).text_color(t.dim).child("•"));
  if (it.marker) line.child(div().flex_none().mt(1).child(Chip.new(`${id}-marker`, { label: it.marker, tone: "outline" })));
  line.child(div().flex_1().min_w(0).text_size(TEXT.field).text_color(t.foreground).child(TextView.markdown(id, it.markdown)));
  const block = v_flex().gap(8).child(line);
  for (const media of it.media) {
    block.child(image(media.path).ml(16).rounded(RADIUS.lg).w_full().h(Math.max(1, mediaWidth - 16) * media.height / media.width).flex_none());
  }
  return block;
}

export function releaseItems(t, note, { width = 0, onSizeChange } = {}) {
  const body = v_flex().id(`release-items-${note.version}`).gap(18);
  if (onSizeChange) body.on_size_change(onSizeChange);
  const mediaWidth = width / settings().zoom;
  let index = 0;
  for (const [name, items] of sections(note.items)) {
    const section = v_flex().gap(10);
    if (name) section.child(SectionLabel.new(`rn-${note.version}-${name}`, { text: name }));
    for (const it of items) section.child(item(t, note, it, index++, mediaWidth));
    body.child(section);
  }
  return body;
}
