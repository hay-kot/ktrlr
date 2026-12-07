import { div, svg } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { closeOverlay, props, run, setShared, shared, shell } from "ktrlr";

const AGENT_SORTS = [
  { id: "priority", label: "Priority", icon: "clock" },
  { id: "grouped", label: "Grouped by session", icon: "layers" },
];
const SESSION_SORTS = [
  { id: "priority", label: "Priority", icon: "clock" },
  { id: "repo", label: "Grouped by repository", icon: "git-branch" },
  { id: "machine", label: "Grouped by machine", icon: "server" },
  { id: "tag", label: "Grouped by tag", icon: "layers" },
];

// `props().sortMenu` is "sessions" for the Sessions section and true for the Agents section.
export function sortMenu(t) {
  const sessions = props().sortMenu === "sessions";
  const sorts = sessions ? SESSION_SORTS : AGENT_SORTS;
  const on = sessions ? (shared("sessions.sort") ?? "repo") : (AGENT_SORTS.find((s) => s.id === shared("agents.sort")) ?? AGENT_SORTS[0]).id;
  const pick = sessions ? (id) => run("sessions.sort", { by: id }) : (id) => setShared("agents.sort", id);
  return v_flex()
    .w_full()
    .p(5)
    .bg(t.popover)
    .text_size(shell().text.field)
    .child(div().px(8).pt(4).pb(6).text_size(shell().text.caption).text_color(t.dim).child(sessions ? "Sort sessions" : "Sort agents"))
    .children(sorts.map((s) => h_flex()
      .id(`sort-${s.id}`)
      .h(shell().row.menu)
      .px(8)
      .gap(9)
      .rounded(shell().radius.control)
      .items_center()
      .text_color(t.foreground)
      .hover((el) => el.bg(t.hover))
      .on_click(() => {
        pick(s.id);
        closeOverlay(props().overlay);
      })
      .child(svg(`icons/ui/${s.icon}.svg`).size(14).flex_none().text_color(t.muted))
      .child(div().flex_1().child(s.label))
      .when(s.id === on, (el) => el.child(svg("icons/ui/check.svg").size(14).flex_none().text_color(t.foreground)))));
}
