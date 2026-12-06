// The tab bar's +. Keep the copy in session-tabs and sheet-tabs the same:
// mods don't share files.
//
// A click makes the kind of tab the space is for: a new workflow in a
// workflow's space (its `new` from the registry), a terminal in plain
// terminals, and the new-tab menu in a session. A right-click always opens the
// menu, so the other kinds stay one step away.
import { run, openOverlay } from "ktrlr";

export function newTip(space) {
  if (space?.new) return `New ${space.new.title.toLowerCase()}`;
  return !space || space.plain ? "New terminal" : "New tab";
}

export function newTab(space, height) {
  if (space?.new) return run(space.new.command, {});
  // Plain terminals are terminals only: agents and views belong to sessions.
  if (!space || space.plain) return run("tab.new", { space: space?.id ?? "terminals" });
  newMenu(space, height);
}

export function newMenu(space, height) {
  openOverlay({ mod: "new-menu", kind: "popup", width: 250, height, props: space ? { space: space.id } : {} });
}
