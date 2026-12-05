// The frame's command palette: everything you can do and every place you can
// go, by name, with its key. Scopes across the top narrow it: All, Go to
// (sessions and their tabs, by name), Actions, Mods (entries mods add with
// `palette` in their mod.json; only when some do) and Keys (what has a key).
// A scope's prefix typed first (@ > + ?) or Tab / Shift+Tab switch scope;
// `app.palette {scope}` opens on one. Fuzzy: your letters in order, word
// starts and runs rank higher. Empty: recent first, then every group.
// Choices are entries of their own ("Layout: Zen"); commands that need a
// name ask for it. Enter runs, ↑/↓ move, ctrl+d closes a tab in Go to, Esc closes.
// The app's own mod: rewritten from the binary on every start.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { exists, readdir, readFile } from "fs/promises";
import { appHome, commands, pages, pageKinds, layouts, keys, run, theme, themes, settings, props, closeOverlay, openOverlay, shared, setShared, modEnabled, paletteEntries, spaces, panes, agents, machines, workspaces, featureEnabled, viewKinds, window as win } from "ktrlr";

// The list keeps one height while you move: rows and group titles have fixed
// heights, and the window shows as many as fit in LIST_H.
// 9 rows: with the search line and the footer it fits the popup (at most 85%
// of the window) down to ~600 px windows at zoom 1.3.
const SHOWN = 9;
const ROW_H = 40;
const HEAD_H = 30;
const LIST_H = SHOWN * ROW_H;
const GROUPS = ["Recent", "Tab", "Pane", "Session", "Layout", "Terminal", "Agent", "Window", "Mod", "App"];

// Each row's icon tile: the command's own, else its group's.
const GROUP_ICON = {
  Tab: "mods/workspace-chrome/square.svg", Page: "mods/page-bar/page.svg", Pane: "mods/pane/split-right.svg",
  Space: "mods/workspace-chrome/git-branch.svg", Session: "mods/workspace-chrome/git-branch.svg",
  Layout: "mods/workspace-chrome/layers.svg", Terminal: "mods/workspace-chrome/terminal.svg",
  Agent: "mods/page-bar/chats.svg", Window: "mods/workspace-chrome/monitor.svg", App: "mods/page-bar/settings.svg",
  Launcher: "mods/workspace-chrome/play.svg",
};
const COMMAND_ICON = {
  "session.new": "mods/workspace-chrome/plus.svg", "terminal.open": "mods/workspace-chrome/terminal.svg",
  "pane.split:down": "mods/pane/split-down.svg", "pane.zoom": "mods/pane/zoom.svg", "pane.close": "mods/workspace-chrome/x.svg",
  "tab.close": "mods/workspace-chrome/x.svg", "app.help": "frame/settings/keyboard.svg", "app.theme": "frame/settings/palette.svg",
  "app.settings": "mods/page-bar/settings.svg", "session.tasks": "mods/page-bar/tasks.svg",
};
const iconOf = (e) => e.icon ?? COMMAND_ICON[`${e.name}:${e.args.direction}`] ?? COMMAND_ICON[e.name] ?? GROUP_ICON[e.group] ?? "frame/palette/command.svg";

// The palette's names for commands: [command, args, group, title, keywords].
const NAMED = [
  ["tab.new", {}, "Tab", "New tab", "tab agent new task"],
  ["tab.rename", {}, "Tab", "Rename tab", "tab"],
  ["tab.close", {}, "Tab", "Close tab", "tab kill"],
  ["tab.next", {}, "Tab", "Next tab", "tab"],
  ["tab.prev", {}, "Tab", "Previous tab", "tab"],
  ["tab.move", { by: -1 }, "Tab", "Move tab left", "tab reorder"],
  ["tab.move", { by: 1 }, "Tab", "Move tab right", "tab reorder"],
  ["page.move", { by: -1 }, "Page", "Move page left", "page tab reorder"],
  ["page.move", { by: 1 }, "Page", "Move page right", "page tab reorder"],
  ["layout.flip", { id: "sidebar" }, "Page", "Move sidebar to the other side", "sidebar left right side"],
  ["pane.split", { direction: "right" }, "Pane", "Split right", "vertical"],
  ["pane.split", { direction: "down" }, "Pane", "Split down", "horizontal"],
  ["pane.close", {}, "Pane", "Close pane", "kill"],
  ["pane.zoom", {}, "Pane", "Zoom pane", "maximize fullscreen"],
  ...["left", "right", "up", "down"].map((d) => ["pane.go", { direction: d }, "Pane", `Focus pane ${d}`, "move go"]),
  ...["left", "right", "up", "down"].map((d) => ["pane.swap", { direction: d }, "Pane", `Swap pane ${d}`, "move"]),
  ["session.new", {}, "Session", "New session…", "coding repo repository checkout agent prompt"],
  ["session.open", { terminal: "agent" }, "Session", "Start agent in session", "coding terminal launch resume"],
  ["session.open", { terminal: "shell" }, "Session", "New terminal in session", "coding shell launch"],
  ["session.tasks", {}, "Session", "Session tasks", "coding issues repository"],
  ["session.stop", {}, "Session", "Stop session", "coding pause end terminals"],
  ["session.start", {}, "Session", "Start session", "coding resume stopped"],
  ["session.recycle", {}, "Session", "Recycle session", "coding checkout end finish free"],
  ["session.delete", {}, "Session", "Delete session", "coding checkout remove kill"],
  ["space.rename", {}, "Session", "Rename session", "workspace"],
  ["space.close", {}, "Session", "Close session terminals", "workspace kill"],
  ["space.next", {}, "Session", "Next session", "workspace"],
  ["space.prev", {}, "Session", "Previous session", "workspace"],
  ["layout.switch", {}, "Page", "Next page", "page switch"],
  ["layout.reset", {}, "Layout", "Reset layout", "new version default restore ktrlr's"],
  ["layout.clone", {}, "Layout", "Duplicate layout", "clone copy customize"],
  ["mod.clone", {}, "Layout", "Duplicate mod", "clone copy customize"],
  ["terminal.open", {}, "Terminal", "New terminal", "shell"],
  ["terminal.copy", {}, "Terminal", "Copy", "clipboard"],
  ["terminal.paste", {}, "Terminal", "Paste", "clipboard"],
  ["agent.next", {}, "Agent", "Next agent", ""],
  ["agent.prev", {}, "Agent", "Previous agent", ""],
  ["window.minimize", {}, "Window", "Minimize window", ""],
  ["window.maximize", {}, "Window", "Maximize window", "restore"],
  ["window.close", {}, "Window", "Close window", "quit"],
  ["app.settings", {}, "App", "Settings", "preferences options config look font theme sound"],
  ["app.help", {}, "App", "Keys", "keybindings shortcuts help"],
  ["app.welcome", {}, "App", "Welcome", "intro start onboarding"],
  ["app.whats_new", {}, "App", "What's new", "release changes news update"],
  ["app.reset", {}, "App", "Reset to the default screen", "escape hatch broken restore"],
  ["app.zoom_in", {}, "App", "Zoom in", "bigger font size"],
  ["app.zoom_out", {}, "App", "Zoom out", "smaller font size"],
  ["app.zoom_reset", {}, "App", "Reset zoom", "font size"],
  ["app.quit", {}, "App", "Quit Ktrlr", "exit"],
];

// Commands that act on something you point at (ids, terminals): not for a list.
const HIDDEN = new Set([
  "space.new", "space.move", "tab.move", "space.select", "tab.select", "pane.focus", "terminal.keep",
  "terminal.park", "terminal.kill", "terminal.show", "agent.focus", "layout.set", "layout.toggle",
  "layout.show", "layout.hide", "layout.resize", "layout.select", "mod.open", "overlay.close",
  "tab.settle", "tab.unsettle",
  "app.palette", "tab.select", "app.hide", "app.hide_others", "app.show_all", "app.theme", "app.settings",
]);

function titleOf(name) {
  const [kind, verb] = name.split(".");
  const noun = kind === "space" ? "session" : kind;
  return { group: noun.charAt(0).toUpperCase() + noun.slice(1), title: `${verb.replace(/_/g, " ")} ${noun}`.replace(/^./, (c) => c.toUpperCase()) };
}

const isObject = (v) => v !== null && typeof v === "object" && !Array.isArray(v);

// The `palette` list of each mods/<name>/mod.json; unreadable ones are skipped.
export async function modPalettes(root) {
  const dir = `${root}/mods`;
  const found = [];
  let names;
  try {
    names = new Set((await readdir(dir)).filter((n) => !n.startsWith(".")).sort());
  } catch {
    return found;
  }
  for (const mod of names) {
    try {
      const list = JSON.parse(await readFile(`${dir}/${mod}/mod.json`, "utf8")).palette;
      if (!Array.isArray(list)) continue;
      if (!modEnabled(mod)) continue;
      for (const p of list) {
        if (!isObject(p)) continue;
        if (p.command === "mod.open") {
          const name = p.args?.name;
          if (typeof name !== "string" || !modEnabled(name)) continue;
          try {
            if (!names.has(name) || !await exists(`${dir}/${name}/main.js`)) continue;
          } catch {
            continue;
          }
        }
        found.push({ ...p, mod });
      }
    } catch {}
  }
  return found;
}

// mod.json's rows, then the ones shown copies added while they run (setPaletteEntries).
export async function paletteMods(root) {
  return [...await modPalettes(root), ...paletteEntries()];
}

const TARGET_ARGS = new Set(["id", "pane", "space", "terminal", "target"]);

// Check the manifest shape here; the command still checks its arguments and live targets.
function modEntry(p, known) {
  if (typeof p.title !== "string" || !p.title.trim() || typeof p.command !== "string") return null;
  const args = p.args ?? {};
  if (!isObject(args)) return null;
  const c = known.get(p.command);
  if (c) {
    const names = c.args.map((a) => a.name);
    for (const [k, v] of Object.entries(args)) {
      if (!names.includes(k) || (TARGET_ARGS.has(k) && v != null && typeof v !== "string")) return null;
    }
    for (const { name, required } of c.args) {
      if (!required || (name === "name" && p.command.endsWith(".rename") && args.name == null)) continue;
      if (args[name] == null || (typeof args[name] === "string" && !args[name].trim())) return null;
    }
  } else {
    const at = p.command.indexOf(".");
    if (at < 1 || p.command.slice(0, at) !== p.mod || !p.command.slice(at + 1).trim() || Object.keys(args).length) return null;
  }
  const group = typeof p.group === "string" ? p.group.trim() : "";
  return {
    fromMod: true,
    name: p.command, args, group: group && group !== "Recent" ? group : "Mod",
    title: p.title, words: `${typeof p.words === "string" ? p.words : ""} ${p.mod}`,
    modArgs: c?.args,
  };
}

function entryId(name, args) {
  return `${name}:${JSON.stringify(args, (_k, value) =>
    isObject(value) ? Object.fromEntries(Object.keys(value).sort().map((k) => [k, value[k]])) : value)}`;
}

// Every entry for the state we're in now.
function entries(mods = []) {
  const known = new Map(commands().map((c) => [c.name, c]));
  const mac = win()?.platform === "macos";
  const refused = spaces().find((w) => w.active)?.refuses ?? [];
  const list = NAMED.filter(([n]) => known.has(n))
    .filter(([n]) => !(mac && n.startsWith("window.")))
    // The shown session's kind decides what applies: a chat has no Recycle, Tasks or agent to open.
    .filter(([n, args]) => !refused.includes(args.terminal ? `${n}:${args.terminal}` : n))
    .map(([name, args, group, title, words]) => ({ name, args, group, title, words }));
  for (const p of pages())
    list.push({ name: "page.select", args: { id: p.id }, group: "Page", title: `Go to ${p.title}`, words: `page ${p.layout}` });
  for (const k of pageKinds().filter((k) => !k.pinned))
    list.push({ name: "page.open", args: { kind: k.layout, new: true }, group: "Page", title: `Open a ${k.title} page`, words: `page new ${k.layout}` });
  // `app.theme` sets the half of its theme's lightness, so only the themes
  // that can show now are offered: dark ones in a dark window, light ones in a
  // light one. A theme named like a layout is that layout's own (as in Settings).
  const dark = Boolean(settings().dark);
  for (const { name, light } of themes()) {
    if (Boolean(light) === dark || (name !== shared("layout") && layouts().includes(name))) continue;
    list.push({ name: "app.theme", args: { name }, group: "App", title: `Theme: ${name.replace(/-/g, " ")}`, words: "colors look" });
  }
  // Anything new in the app shows up too, until it gets a better name here.
  const named = new Set(NAMED.map(([n]) => n));
  for (const c of known.values()) {
    if (named.has(c.name) || HIDDEN.has(c.name) || c.args.some((a) => a.required && a.name !== "name")) continue;
    // A launcher (settings.json) brings its own name.
    const naming = c.title ? { group: "Launcher", title: c.title } : titleOf(c.name);
    list.push({ name: c.name, args: {}, ...naming, words: c.about });
  }
  const all = list.map((e) => ({ ...e, id: `${e.name}:${JSON.stringify(e.args)}` }));
  if (!mods.length) return all;
  const have = new Set(all.map((e) => entryId(e.name, e.args)));
  for (const p of mods) {
    const e = modEntry(p, known);
    const id = e && entryId(e.name, e.args);
    if (!e || have.has(id)) continue;
    have.add(id);
    all.push({ ...e, id });
  }
  return all;
}

// ---- Go to: sessions and their tabs, by the names people know them by.

const MARK = { ansi6: "#22a99a", ansi3: "#e3814f", ansi4: "#5b8def", ansi5: "#8b7cf6", ansi2: "#3fae6a", ansi1: "#d9649a" };

// Space colors, kept by space id in shared "space.colors": a theme
// color name ("ansi6") or a picked #rrggbb. A space seen without one gets
// the theme color fewest spaces use, once; every mod does the same in the
// same order, so they agree, and adding or renaming spaces moves nothing.
const PROJECT_COLORS = ["ansi6", "ansi3", "ansi4", "ansi5", "ansi2", "ansi1"];
function spaceColors() {
  const ids = new Set(spaces().map((p) => p.id));
  const kept = Object.fromEntries(Object.entries(shared("space.colors") ?? {}).filter(([id]) => ids.has(id)));
  let changed = Object.keys(kept).length !== Object.keys(shared("space.colors") ?? {}).length;
  for (const p of spaces()) {
    if (kept[p.id] || p.name === "~") continue;
    const uses = (c) => Object.values(kept).filter((v) => v === c).length;
    kept[p.id] = PROJECT_COLORS.reduce((best, c) => (uses(c) < uses(best) ? c : best));
    changed = true;
  }
  if (changed) setShared("space.colors", kept);
  return kept;
}
function spaceColor(t, p) {
  if (p.plain || p.name === "~") return t.dim;
  const c = p.color ?? spaceColors()[p.id] ?? PROJECT_COLORS[0];
  return c.startsWith("#") ? c : (MARK[c] ?? t[c]);
}

// Keep the whole leading emoji in the avatar (same rule in spaces).
const EMOJI = /^(?:[#*0-9]\uFE0F?\u20E3|\p{Regional_Indicator}{2}|(?:\p{Emoji_Presentation}|(?=[\u{1F000}-\u{1FFFF}])\p{Extended_Pictographic}|\p{Extended_Pictographic}(?=\uFE0F)|\p{Emoji_Modifier_Base}(?=\p{Emoji_Modifier}))\uFE0F?[\p{Emoji_Modifier}\u{E0020}-\u{E007F}]*(?:\u200D\p{Extended_Pictographic}\uFE0F?\p{Emoji_Modifier}?)*)(?![\p{Grapheme_Extend}\p{Emoji_Modifier}\u200D])/u;
const avatar = (name) => EMOJI.exec(name)?.[0] ?? ([...name][0]?.toUpperCase() ?? "?");

// What the session tab bar calls a tab (session-tabs' label): a name someone
// gave it, else its view, else its agent's live title or program.
const clean = (s) => (s ?? "").replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();
function tabLabel(tab, lead) {
  if (tab.view && !tab.named) return tab.view.title;
  const prog = lead?.program?.name;
  const base = tab.named ? tab.name : lead?.display ?? prog ?? "Terminal";
  if (!lead?.program?.agent || tab.named) return base;
  const live = clean(lead.title);
  const restates = prog && live.toLowerCase().startsWith(prog.toLowerCase());
  return live && live !== lead.terminal && !restates && !/^[~/]/.test(live) ? live : base;
}
// The sidebar lists every space that is not a session's under Terminals, so Go to does too.
const isSession = (w) => !w.plain && w.session !== false;
const spaceTitle = (w) => (isSession(w) ? w.title ?? w.name : "Terminals");
const URGENCY = { blocked: 3, done: 2, working: 1 };

// Every tab, session by session: the ones that need you first. The id is
// searchable (words) but never a label.
function places() {
  const shown = panes();
  const all = agents();
  const list = spaces().map((w, i) => ({ w, i })).sort((a, b) => (URGENCY[b.w.status] ?? 0) - (URGENCY[a.w.status] ?? 0) || a.i - b.i);
  // One group a session, one for all the terminals, in the order they first come.
  const groups = new Map();
  for (const { w } of list) {
    const key = isSession(w) ? w.id : "terminals";
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(w);
  }
  return [...groups.entries()].flatMap(([key, ws]) => ws.flatMap((w) => w.tabs.map((tab) => {
    const lead = shown.find((p) => p.tab === tab.id && p.program?.agent) ?? shown.find((p) => p.tab === tab.id);
    const who = all.filter((a) => a.tab === tab.id).map((a) => a.program?.name ?? "agent");
    const title = tabLabel(tab, lead);
    return {
      name: "tab.select", args: { id: tab.id }, id: `tab.select:${JSON.stringify({ id: tab.id })}`,
      group: spaceTitle(w), title, place: { w, first: ws[0], key, tab, lead, who: who.filter((n) => n !== title).join(" · ") },
      words: `${w.repo ?? ""} ${w.branch ?? ""} ${who.join(" ")} ${w.id}`,
    };
  })));
}

// This computer's workspaces first, then each machine's, by name.
const chatWorkspaces = () => workspaces().slice().sort((a, b) => (a.machine === "local" ? 0 : 1) - (b.machine === "local" ? 0 : 1) || a.machine.localeCompare(b.machine) || a.name.localeCompare(b.name));

// New work, named as the + menu names it: in the shown session or terminals.
function newWork() {
  const here = spaces().find((w) => w.active);
  const remote = machines().filter((m) => m.name && m.layout === "ready").map((m) => m.name);
  const entry = (args, title, icon, name = "tab.new") => ({ name, args, title, icon, group: "New", words: "new create add", id: `${name}:${JSON.stringify(args)}` });
  return [
    entry({}, "New session…", "mods/workspace-chrome/plus.svg", "session.new"),
    entry({ space: here?.id }, "New terminal", "mods/workspace-chrome/terminal.svg"),
    ...(here ? viewKinds(here.id) : []).map((v) => entry({ space: here.id, view: v.kind }, `New ${v.title} tab`, `mods/page-bar/${v.icon}.svg`)),
    ...remote.map((m) => entry({ machine: m }, `New terminal on ${m}`, "mods/workspace-chrome/server.svg", "space.new")),
    ...(featureEnabled("chats") ? chatWorkspaces() : []).map((w) => entry({ workspace: w.id }, w.machine === "local" ? `New chat in ${w.name}` : `New chat in ${w.name} on ${w.machine}`, "mods/page-bar/chats.svg", "chat.new")),
  ].map((e) => ({ ...e, goto: true }));
}

// ---- Scopes

const SCOPES = [
  { id: "all", label: "All", prefix: "" },
  { id: "goto", label: "Go to", prefix: "@" },
  { id: "actions", label: "Actions", prefix: ">" },
  { id: "mods", label: "Mods", prefix: "+" },
  { id: "keys", label: "Keys", prefix: "?" },
];

// The global key whose action runs the same command and arguments.
function keyOf(e, bound) {
  const [first, ...other] = Object.keys(e.args);
  const value = e.args[first];
  let want = first === undefined ? e.name : null;
  if (typeof value === "string" || typeof value === "number") {
    const numericIndex = e.modArgs?.some((a) => a.name === "index") && /^\+?\d+$/.test(String(value));
    const shorthand = numericIndex
      ? first === "index" && Number.isSafeInteger(value) && value >= 0
      : first === e.modArgs?.[0]?.name && typeof value === "string";
    if (!e.modArgs || (!other.length && shorthand)) want = `${e.name}:${value}`;
  }
  for (const { section, keys, action } of bound) {
    if (section !== "global") continue;
    if (action === want) return keys;
    if (e.modArgs && action.startsWith("{")) {
      try {
        const { command, args = {} } = JSON.parse(action);
        if (command === e.name && entryId(command, args) === e.id) return keys;
      } catch {}
    }
  }
  return null;
}

function formatShortcut(keys, mac) {
  const labels = mac
    ? { control: "⌃", alt: "⌥", shift: "⇧", platform: "⌘", function: "Fn" }
    : { control: "Ctrl", alt: "Alt", shift: "⇧", platform: "Super", function: "Fn" };
  const modifier = new Map([
    ["ctrl", "control"], ["alt", "alt"], ["shift", "shift"], ["fn", "function"],
    ["cmd", "platform"], ["super", "platform"], ["win", "platform"],
    ["secondary", mac ? "platform" : "control"],
  ]);
  const keyLabels = new Map([...Object.entries(labels), ["escape", "Esc"], ["pageup", "Page Up"], ["pagedown", "Page Down"]]);
  const lowerAscii = text => text.replace(/[A-Z]/g, letter => letter.toLowerCase());

  return (keys ?? "").split(/\p{White_Space}+/u).filter(Boolean).map(stroke => {
    const parts = stroke.split("-");
    const held = new Set();
    let key;
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      const lower = lowerAscii(part);
      const mod = modifier.get(lower);
      if (mod) {
        held.add(mod);
      } else if (i === parts.length - 1) {
        if (/^[A-Z]$/.test(part)) held.add("shift");
        key = lower;
      } else if (parts[i + 1] === "" && stroke.endsWith("-")) {
        key = "-";
        break;
      } else if (parts[i + 1].length > 1 && parts[i + 1].startsWith(">")) {
        key = part;
        i++;
      } else {
        return stroke;
      }
    }
    // A modifier-only stroke presses the first held key in GPUI's priority order.
    if (key === undefined) {
      key = ["shift", "control", "alt", "platform", "function"].find(mod => held.has(mod));
      if (key === undefined) return stroke;
      held.delete(key);
    }
    const first = [...key][0] ?? "";
    const label = keyLabels.get(key) ?? first.toUpperCase() + key.slice(first.length);
    return [...Object.keys(labels).filter(mod => held.has(mod)).map(mod => labels[mod]), label].join(mac ? "" : " ");
  }).join(", ");
}

// Fuzzy score of `q` in `text`, with the matched positions; null: no match.
function fuzzy(q, text) {
  const t = text.toLowerCase();
  let score = 0;
  let at = 0;
  let run = 0;
  const hits = [];
  for (const ch of q) {
    const i = t.indexOf(ch, at);
    if (i < 0) return null;
    const start = i === 0 || /[\s:.\-_/]/.test(t[i - 1]);
    run = i === at && hits.length ? run + 1 : 0;
    score += 1 + (start ? 6 : 0) + run * 3 - Math.min(i - at, 6) * 0.3;
    hits.push(i);
    at = i + 1;
  }
  return { score: score - text.length * 0.02, hits };
}

export default class Palette extends View {
  init(_props, cx) {
    this.query = "";
    this.scope = SCOPES.some((c) => c.id === props()?.scope) ? props().scope : "all";
    this.input = InputState.new({ placeholder: "Search or run a command…" });
    this.input.on("change", (_e, cx) => {
      this.typed(this.input.value());
      cx.notify();
    });
    this.input.on("submit", () => this.go(this.rows()[this.at]?.e));
    this.input.focus();
    cx.timer.after(600, () => this.input.focus());
    this.at = 0;
    // How far the list is scrolled, px.
    this.scroll = 0;
    this.recent = JSON.parse(localStorage.getItem("recent") ?? "[]");
    this.handle = cx.focus_handle();
    this.mods = [];
    cx.spawn(async (cx) => {
      const mods = await paletteMods(appHome());
      if (!mods.length) return;
      this.mods = mods;
      cx.notify();
    });
  }

  close() {
    closeOverlay(props().overlay);
  }

  // A scope's prefix typed first switches to it and leaves the rest as the query.
  typed(value) {
    const to = this.scopes().find((c) => c.prefix && value.startsWith(c.prefix));
    if (to) {
      this.scope = to.id;
      value = value.slice(to.prefix.length);
      this.input.set_value(value);
    }
    this.query = value;
    this.at = 0;
    this.scroll = 0;
  }

  // Only scopes with something in them: Mods shows once a mod adds entries.
  scopes() {
    return SCOPES.filter((c) => c.id !== "mods" || this.mods?.length);
  }

  cycle(by) {
    const list = this.scopes();
    const at = Math.max(0, list.findIndex((c) => c.id === this.scope));
    this.scope = list[(at + by + list.length) % list.length].id;
    this.at = 0;
    this.scroll = 0;
  }

  go(e) {
    if (!e) return;
    this.recent = [e.id, ...this.recent.filter((r) => r !== e.id)].slice(0, 20);
    localStorage.setItem("recent", JSON.stringify(this.recent));
    this.close();
    if (e.name === "mod.clone" && !e.args.name) {
      openOverlay({ mod: "prompt", kind: "dialog", width: 380, props: {
        title: "Duplicate mod", hint: "Mod to copy; creates <name>-copy",
        command: { name: "mod.clone", args: {} },
      } });
    } else {
      run(e.name, e.name === "layout.clone" && !e.args.name ? { name: shared("layout") ?? "main" } : e.args);
    }
  }

  // The scope's entries; Keys needs the bindings to know.
  pool(bound) {
    const actions = entries(this.mods);
    const goto = [...places(), ...newWork()];
    if (this.scope === "goto") return goto;
    if (this.scope === "actions") return actions;
    if (this.scope === "mods") return actions.filter((e) => e.fromMod);
    if (this.scope === "keys") return actions.filter((e) => keyOf(e, bound));
    return [...actions, ...goto];
  }

  // The rows to show: grouped when empty, ranked while typing.
  rows(bound = keys()) {
    const all = this.pool(bound);
    const q = this.query.trim().toLowerCase().replace(/\s+/g, "");
    if (!q) {
      const head = (e) => ({ e, head: e.place?.key ?? e.group, session: e.place?.first });
      if (this.scope === "goto") return all.map(head);
      const recent = this.scope === "all" ? this.recent.map((id) => all.find((e) => e.id === id)).filter(Boolean).slice(0, 5) : [];
      // All: the shown session's tabs after Recent, then the commands; other sessions are a scope away.
      const here = this.scope === "all" ? all.filter((e) => e.place?.w.active && !recent.includes(e)) : [];
      const rest = GROUPS.slice(1).flatMap((g) => all.filter((e) => !e.place && e.group === g && !recent.includes(e)));
      const others = all.filter((e) => !e.place && !GROUPS.includes(e.group) && !recent.includes(e));
      return [...recent.map((e) => ({ e, head: "Recent" })), ...here.map(head), ...[...rest, ...others].map(head)];
    }
    const rank = (e) => this.recent.indexOf(e.id);
    return all
      .map((e) => {
        const title = fuzzy(q, e.title);
        const more = fuzzy(q, `${e.group} ${e.title} ${e.place ? "" : e.name} ${e.words}`);
        const best = title ?? (more && { score: more.score - 4, hits: [] });
        return best && { e, score: best.score, hits: best.hits };
      })
      .filter(Boolean)
      .sort((a, b) => b.score - a.score || (rank(a.e) < 0 ? 99 : rank(a.e)) - (rank(b.e) < 0 ? 99 : rank(b.e)));
  }

  title(t, text, hits, on) {
    if (!hits?.length) return div().text_color(on ? t.foreground : t.muted).child(text);
    const parts = [];
    let cur = "";
    let lit = false;
    [...text].forEach((ch, i) => {
      const h = hits.includes(i);
      if (h !== lit && cur) {
        parts.push([cur, lit]);
        cur = "";
      }
      lit = h;
      cur += ch;
    });
    if (cur) parts.push([cur, lit]);
    return h_flex().children(parts.map(([s, h]) => div().text_color(h ? t.accent : on ? t.foreground : t.muted).when(h, (d) => d.font_semibold()).child(s.replace(/ /g, "\u00a0"))));
  }

  // A session's tile and name, with its repo and branch dim, over its tabs.
  sessionHead(t, w) {
    return h_flex().gap(8).items_center().text_size(11.5).font_semibold().text_color(t.muted)
      .child(h_flex().size(16).flex_none().rounded(4).bg(spaceColor(t, w)).items_center().justify_center().text_size(9.5).font_bold().text_color("#ffffff").child(avatar(spaceTitle(w))))
      .child(div().flex_none().child(spaceTitle(w)))
      .when(Boolean(w.repo || w.branch), (el) => el.child(div().min_w(0).truncate().font_normal().text_color(t.dim).child([w.repo, w.branch].filter(Boolean).join(" · "))));
  }

  tile(t, e, on) {
    const ink = on ? t.foreground : t.muted;
    const program = e.place?.lead?.program;
    const glyph = e.place?.tab.view ? svg(`mods/page-bar/${e.place.tab.view.icon}.svg`).size(14).text_color(ink)
      : e.place && program?.icon ? (program.tint ? svg(program.icon).size(14).text_color(ink) : image(program.icon).size(14))
      : svg(e.place ? "mods/workspace-chrome/terminal.svg" : iconOf(e)).size(14).text_color(ink);
    return h_flex().size(26).flex_none().rounded(6).bg(t.raised).items_center().justify_center().child(glyph);
  }

  status(t, st) {
    if (st === "working") return svg("mods/workspace-chrome/spinner.svg").size(12).flex_none().text_color(t.working).spin(900);
    if (st === "blocked" || st === "done") return div().size(7).flex_none().rounded(4).bg(t[st]);
    return null;
  }

  render() {
    const t = theme();
    const bound = keys();
    const rows = this.rows(bound);
    this.at = Math.min(this.at, Math.max(0, rows.length - 1));
    // One continuous strip: each row (and the group title before it) at a
    // fixed y. Scrolling moves the strip in pixels, only as far as it takes to
    // keep the selected row (and its group's title, if it opens one) in view.
    const tops = [];
    let y = 0;
    rows.forEach((r, i) => {
      const head = !this.query && (i === 0 || r.head !== rows[i - 1].head);
      tops.push({ head, title: y, row: y + (head ? HEAD_H : 0) });
      y += (head ? HEAD_H : 0) + ROW_H;
    });
    const total = y;
    const fixed = total > LIST_H;
    this.maxScroll = Math.max(0, total - LIST_H);
    const sel = tops[this.at];
    if (sel) {
      const from = sel.head ? sel.title : sel.row;
      if (from < this.scroll) this.scroll = from;
      if (sel.row + ROW_H > this.scroll + LIST_H) this.scroll = sel.row + ROW_H - LIST_H;
    }
    this.scroll = Math.max(0, Math.min(this.scroll, this.maxScroll));
    const mac = win()?.platform === "macos";
    // In a scrolling list each item is placed at its edges from the model
    // above, not stacked: GPUI rounds every height to whole pixels, and a
    // stack of rounded heights drifts away from the model (19 px at zoom 1.3
    // by row 40, cutting the selection off). Edges from the model can't add up.
    const place = (el, start, end) =>
      fixed
        ? el.absolute().left(0).right(0).top(start - this.scroll).bottom(LIST_H - (end - this.scroll))
        : el.flex_none().h(end - start);
    const visible = (start, end) => !fixed || (end > this.scroll && start < this.scroll + LIST_H);
    const list = [];
    rows.forEach((r, i) => {
      const { head, title, row } = tops[i];
      if (head && visible(title, row)) {
        const heading = place(h_flex(), title, row).px(20).pb(7).items_end();
        list.push(r.session ? heading.child(this.sessionHead(t, r.session)) : heading.text_size(10.5).font_semibold().text_color(t.dim).child(r.head.toUpperCase()));
      }
      if (!visible(row, row + ROW_H)) return;
      const on = i === this.at;
      const k = keyOf(r.e, bound);
      list.push(
        place(h_flex(), row, row + ROW_H)
          .id(`pl-${i}`)
          .mx(8)
          .px(10)
          .gap(12)
          .items_center()
          .rounded(8)
          .cursor_pointer()
          .text_size(13)
          .when(on, (el) => el.bg(t.selected))
          .when(!on, (el) => el.hover((s) => s.bg(t.hover)))
          .on_click(() => this.go(r.e))
          .child(this.tile(t, r.e, on))
          .child(h_flex().flex_1().min_w(0).gap(8).items_center()
            // Under its own group's heading a row needs no category, as in Hive.
            .when(Boolean(this.query) || r.head === "Recent", (el) => el.child(div().flex_none().text_color(t.dim).child(`${r.e.group} ›`)))
            .child(div().min_w(0).truncate().child(this.title(t, r.e.title, r.hits, true)))
            .when(Boolean(r.e.place?.who), (el) => el.child(div().flex_none().text_size(11.5).text_color(t.dim).child(r.e.place.who))))
          .when(Boolean(r.e.place && this.status(t, r.e.place.tab.status)), (el) => el.child(this.status(t, r.e.place.tab.status)))
          .when(Boolean(k), (el) => el.child(div().flex_none().text_size(11.5).text_color(t.dim).child(formatShortcut(k, mac))))
          // The Enter chip keeps its place on every row, so moving the selection shifts nothing.
          .child(h_flex().w(30).h(20).flex_none().rounded(5).items_center().justify_center().bg(t.accent).text_color(t.accent_foreground)
            .text_size(12).font_semibold().opacity(on ? 1 : 0).child("↵")),
      );
    });
    const hint = (k, what) => h_flex().gap(6).items_center().child(div().text_color(t.muted).child(k)).child(what);
    return v_flex()
      .id("palette")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .bg(t.popover)
      .on_key_down((e, cx) => {
        const k = e.key;
        if (k === "escape") return this.close();
        const sel = rows[this.at]?.e;
        // Stops at the ends: wrapping jumps out of sight.
        if (k === "down") this.at = Math.min(this.at + 1, rows.length - 1);
        else if (k === "up") this.at = Math.max(this.at - 1, 0);
        else if (k === "pagedown") this.at = Math.min(this.at + SHOWN, rows.length - 1);
        else if (k === "pageup") this.at = Math.max(this.at - SHOWN, 0);
        else if (k === "tab") this.cycle(e.modifiers.shift ? -1 : 1);
        else if (k === "d" && e.modifiers.control && sel?.place) {
          this.close();
          return run("tab.close", { id: sel.place.tab.id });
        }
        else return;
        cx.stop_propagation();
        cx.notify();
      })
      .child(
        h_flex().h(44).flex_none().px(12).gap(2).items_end().border_b_1().border_color(t.border)
          .children(this.scopes().map((c) => {
            const on = c.id === this.scope;
            return v_flex().id(`scope-${c.id}`).h_full().px(10).justify_end().cursor_pointer()
              .on_click((_e, cx) => { this.scope = c.id; this.at = 0; this.scroll = 0; this.input.focus(); cx.notify(); })
              .child(h_flex().flex_1().gap(6).items_center().text_size(13).text_color(on ? t.foreground : t.dim)
                .when(!on, (el) => el.hover((s) => s.text_color(t.muted)))
                .when(Boolean(c.prefix), (el) => el.child(div().text_color(t.dim).child(c.prefix)))
                .child(c.label))
              // The underline keeps its height on every tab, so switching moves nothing.
              .child(div().h(2).rounded(1).bg(t.accent).opacity(on ? 1 : 0));
          })),
      )
      .child(
        h_flex()
          .h(52)
          .flex_none()
          .px(20)
          .gap(12)
          .items_center()
          .border_b_1()
          .border_color(t.border)
          .child(svg("mods/workspace-chrome/search.svg").size(17).text_color(t.dim))
          .child(Input.new(this.input).flex_1().h_full().text_size(15).text_color(t.foreground))
          .child(div().id("palette-esc").flex_none().px(6).py(1).rounded(5).border_1().border_color(t.border).text_size(11).text_color(t.dim)
            .cursor_pointer().hover((s) => s.text_color(t.foreground)).on_click(() => this.close()).child("esc")),
      )
      .child(
        rows.length
          ? div()
              .id("palette-rows")
              .relative()
              .my(6)
              .when(fixed, (el) => el.h(LIST_H).overflow_hidden())
              .on_scroll_wheel((e, cx) => {
                // The event bridge converts both wheel and touchpad deltas to pixels.
                this.scroll = Math.max(0, Math.min(this.scroll - e.delta.y, this.maxScroll));
                // The selection stays on screen, so the next frame doesn't scroll back to it.
                // A row that opens a group is shown with its title, so the title counts.
                while (this.at < rows.length - 1 && (tops[this.at].head ? tops[this.at].title : tops[this.at].row) < this.scroll) this.at++;
                while (this.at > 0 && tops[this.at].row + ROW_H > this.scroll + LIST_H) this.at--;
                cx.notify();
              })
              .children(fixed ? list : [v_flex().children(list)])
          : div().px(20).py(16).text_size(13).text_color(t.dim).child(this.query ? `Nothing matches "${this.query}".` : "Nothing here yet."),
      )
      .child(
        h_flex().h(36).flex_none().px(20).gap(18).items_center().border_t_1().border_color(t.border).bg(t.chrome)
          .text_size(11.5).text_color(t.dim)
          .child(hint("↑↓", "navigate"))
          .child(hint("↵", "run"))
          .child(hint("⇥", "scope")),
      );
  }
}
