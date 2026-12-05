// Stands in for a panel whose view isn't built yet: props.title and props.body.
import { View, div } from "gpui-kit";
import { v_flex } from "gpui-base";
import { props, theme } from "ktrlr";

export default class Placeholder extends View {
  render() {
    const t = theme(), p = props() ?? {};
    return v_flex().size_full().items_center().justify_center().gap(8).p(24).bg(t.background)
      .child(div().text_size(14).font_medium().text_color(t.foreground).child(p.title ?? "Coming soon"))
      .when(Boolean(p.body), el => el.child(div().max_w(320).text_size(12.5).text_center().text_color(t.muted).child(p.body)));
  }
}
