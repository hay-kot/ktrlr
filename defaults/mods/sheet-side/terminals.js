import { div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { panes, spaces, run } from "ktrlr";
import { appIcon, mark } from "./agents.js";

// Terminals no session owns: the panes of every space that is not a daemon session's.
export function plainTerminals() {
  const plain = spaces().filter(s => !s.session);
  const tabs = new Map(plain.flatMap(s => s.tabs.map(tab => [tab.id, { tab, machine: s.machine }])));
  const panesIn = new Map();
  for (const p of panes()) if (p.terminal && tabs.has(p.tab)) panesIn.set(p.tab, (panesIn.get(p.tab) ?? 0) + 1);
  return panes().filter(p => p.terminal && tabs.has(p.tab)).map(p => {
    const { tab, machine } = tabs.get(p.tab);
    // A tab named for its one terminal ("logs") names that terminal too, as in the sessions tree.
    return { ...p, machine, tabName: tab.named && panesIn.get(p.tab) === 1 ? tab.name : null };
  });
}

// A new terminal outside any session, on this computer.
export const newPlainTerminal = () => run("tab.new", { space: "terminals" });

function label(p) {
  const title = (p.title ?? "").trim();
  return p.name || p.tabName || (title && title !== p.terminal ? title : "") || p.program?.name || "terminal";
}

export function terminalRows(t, rail) {
  return plainTerminals().map(p => {
    const pic = appIcon(p.program, 15, t) ?? svg("mods/workspace-chrome/terminal.svg").size(15).flex_none().text_color(t.dim);
    const row = h_flex().id(`plain-${p.pane}`).h(30).rounded(7).flex_none().items_center()
      .when(p.focused, el => el.bg(t.selected))
      .hover(s => s.bg(t.hover)).cursor_pointer()
      .tooltip([label(p), p.cwd, p.machine].filter(Boolean).join(" · "))
      .on_click(() => run("pane.focus", { pane: p.pane }));
    if (rail) return row.justify_center().child(pic);
    return row.px(8).gap(7).child(pic)
      .child(div().flex_1().min_w(0).truncate().text_color(p.status === "idle" && !p.focused ? t.muted : t.foreground).child(label(p)))
      .when(Boolean(p.machine), el => el.child(div().text_size(10).text_color(t.dim).child(p.machine)))
      .when(Boolean(p.status), el => el.child(mark(t, p.status, true)));
  });
}
