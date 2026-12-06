// First-run welcome over the live app; records finished/skipped in frame.welcomed.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, InputState, Input } from "gpui-base";
import { spaces, run, theme, props, closeOverlay, setShared, shared, hc, appHome, readTextFile, writeTextFile, settings, layout, keys, window, daemonCall, daemonMachines, knownAgents, updates, nextCommand } from "ktrlr";

const I = (name) => `frame/welcome/${name}.svg`;
const W = (name) => `mods/workspace-chrome/${name}.svg`;
const PAGES = 6;
const PAGE_HIVE = 5;
const LEVEL_LABELS = { ask: "Ask", auto: "Auto-edit", full: "Full access" };
const ASK = "Read ~/.config/ktrlr/AGENTS.md, then tell me what you can change in Ktrlr.";
const DISCORD = "https://discord.gg/MbjyQj9fGa";
const MIGRATE = "Run `ktrl hive inventory`, show me the groups it found in my Hive setup, and run `ktrl hive import --groups ...` with the ones I pick. Use --dry-run first and tell me what it would add.";
const APPEARANCES = [
  [null, "System"],
  ["light", "Light"],
  ["dark", "Dark"],
];
// The panels the layout offers (its "panel-body" stack), as the tab bar's buttons.
const PANELS = [
  { id: "files", icon: "files", title: "Files", about: "The folder you're in as a tree. Open a file to read it, highlighted." },
  { id: "changes", icon: "git-compare", title: "Changes", about: "What your agents changed: every file with its diff, and a commit box." },
];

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

function bound(action) {
  const k = keys().find((b) => b.section === "global" && b.action === action);
  return formatShortcut(k?.keys, window()?.platform === "macos");
}

function find(node, id) {
  if (!node) return null;
  if (node.id === id) return node;
  for (const c of node.children ?? []) {
    const f = find(c, id);
    if (f) return f;
  }
  return null;
}

export default class Welcome extends View {
  init(_props, cx) {
    this.page = 1;
    this.machines = [];
    this.copied = null;
    this.appearance = null;
    this.agentMachine = "local";
    this.agentState = {};
    this.catalog = null;
    this.hiveFound = null;
    this.repoMachine = "local";
    this.repoState = {};
    this.repoTyped = "";
    this.repoInputFocused = false;
    this.repoInput = InputState.new({ placeholder: "Add a folder, such as ~/work" });
    this.repoInput.on("change", (_e, cx) => {
      this.repoTyped = this.repoInput.value();
      cx.notify();
    });
    this.repoInput.on("submit", (_e, cx) => this.addRepoFolder(cx));
    this.repoInput.on("focus", (_e, cx) => {
      this.repoInputFocused = true;
      cx.notify();
    });
    this.repoInput.on("blur", (_e, cx) => {
      this.repoInputFocused = false;
      cx.notify();
    });
    this.started = false;
    this.handle = cx.focus_handle();
    this.handle.focus();
    // It opens while the window is still starting, which takes the keyboard
    // back for its first pane: take it again once that's done.
    cx.timer.after(600, () => this.handle.focus());
    cx.spawn(async (cx) => {
      try {
        this.appearance = JSON.parse((await readTextFile(`${appHome()}/settings.json`)) ?? "{}").appearance ?? null;
      } catch {}
      await this.loadMachines();
      cx.notify();
    });
    // On a first launch the daemon is still starting: ask it nothing until it is
    // connected, and stop watching once it has been asked.
    const startWhenConnected = (cx) => {
      if (this.started) return;
      if (!this.daemonConnected()) return cx.notify();
      this.started = true;
      this.loadAgents("local", cx);
      this.loadRepos("local", cx);
      cx.spawn(async (cx) => {
        const found = await daemonCall("hive.inventory", { machine: "local" });
        this.hiveFound = Boolean(found.ok && found.result.found);
        cx.notify();
      });
    };
    startWhenConnected(cx);
    cx.timer.every(500, startWhenConnected);
    // `ktrlr do frame-welcome.next` / `frame-welcome.back` act as Enter and Left, so an agent can walk the steps.
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        if (command === "next") this.page === PAGES ? this.start() : this.next(cx);
        else if (command === "back") this.go(this.page - 1, cx);
      }
    });
    // Machines added meanwhile (the Add a machine dialog) appear.
    cx.timer.every(3000, (cx) => {
      if (this.page !== PAGES) return;
      cx.spawn(async (cx) => {
        await this.loadMachines();
        cx.notify();
      });
    });
  }

  async loadMachines() {
    const r = await hc(["machine", "ls", "--json"]).catch(() => null);
    try {
      this.machines = r?.code === 0 ? (JSON.parse(r.stdout).machines ?? []).filter((m) => !m.temporary) : [];
    } catch {
      this.machines = [];
    }
  }

  // Agents (step 1) ----------------------------------------------------

  daemonConnected() {
    return updates().daemon?.state === "connected";
  }

  connectedMachines() {
    return daemonMachines().filter((m) => m.link === "connected").map((m) => m.name);
  }

  // The agents the app knows from programs.json, each with the command a profile runs.
  async agentCatalog() {
    this.catalog ??= (await knownAgents()).map((p) => ({ key: p.key, name: p.name, icon: p.icon, tint: p.tint, command: p.run[0] }));
    return this.catalog;
  }

  // The last answer stays (faded) while a new one loads, so rows never jump.
  loadAgents(machine, cx) {
    const state = (this.agentState[machine] ??= { rows: null, loading: true, token: 0, error: null });
    const token = ++state.token;
    state.loading = true;
    state.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      let rows = null;
      let error = null;
      try {
        const catalog = await this.agentCatalog();
        const answer = await daemonCall("agent.detect", { machine, commands: [...new Set(catalog.map((p) => p.command))] });
        if (!answer.ok) throw new Error(answer.error?.message || "The check didn't run.");
        const found = new Map(answer.result.agents.filter((a) => a.found).map((a) => [a.command, a]));
        const old = new Map((state.rows ?? []).map((r) => [r.key, r]));
        const anyProfile = catalog.some((p) => found.get(p.command)?.profile);
        rows = catalog.filter((p) => found.has(p.command)).map((p) => {
          const d = found.get(p.command);
          const row = old.get(p.key) ?? { ...p, use: anyProfile ? Boolean(d.profile) : true, level: d.profile?.level ?? "ask", error: null };
          Object.assign(row, { path: d.found, levels: d.levels, profile: d.profile, wiring: d.wiring });
          if (row.wireMcp === undefined) {
            const now = d.wiring.current;
            const any = now.mcp || now.skills;
            Object.assign(row, { wireMcp: d.wiring.mcp && (any ? now.mcp : true), wireSkills: d.wiring.skills && (any ? now.skills : true), wireError: null });
          }
          return row;
        });
        if (!rows.some((r) => r.key === state.default && r.use)) {
          const used = rows.filter((r) => r.use);
          state.default = (used.find((r) => r.profile?.default) ?? used.find((r) => r.key === "claude") ?? used[0])?.key ?? null;
        }
      } catch (e) {
        error = String(e?.message ?? e).replace(/^`[^`]*`:\s*/, "");
      }
      if (state.token !== token) return;
      if (rows) state.rows = rows;
      state.error = error;
      state.loading = false;
      cx.notify();
    });
  }

  pickAgentMachine(machine, cx) {
    this.agentMachine = machine;
    if (!this.agentState[machine]) this.loadAgents(machine, cx);
    cx.notify();
  }

  // Writes one profile per checked agent, stopping at the first the daemon refuses.
  async applyAgents(cx) {
    const machine = this.agentMachine;
    const state = this.agentState[machine];
    const rows = (state?.rows ?? []).filter((r) => r.use);
    if (!rows.length || state.applying) return !state?.applying;
    state.applying = true;
    rows.forEach((r) => (r.error = null));
    cx.notify();
    let ok = true;
    for (const r of rows) {
      const input = { machine, name: r.profile?.name ?? r.key, default: r.key === state.default };
      if (!r.profile && r.command !== r.key) input.command = r.command;
      if (r.levels.length) input.level = r.level;
      const answer = await daemonCall("agent.set", input);
      if (!answer.ok) {
        r.error = answer.error?.message || "It didn't work.";
        ok = false;
        break;
      }
    }
    state.applying = false;
    cx.notify();
    return ok;
  }

  next(cx) {
    const apply = { 1: () => this.applyAgents(cx), 2: () => this.applyWiring(cx), 3: () => this.applyRepos(cx) }[this.page];
    if (!apply) return this.go(this.page + 1, cx);
    if (!this.daemonConnected() || this.agentState[this.agentMachine]?.applying || this.repoState[this.repoMachine]?.applying) return;
    const from = this.page;
    cx.spawn(async (cx) => {
      if (await apply()) this.go(from + 1, cx);
    });
  }

  // Repos (step 3) -----------------------------------------------------

  // The answer lists the configured folders, the usual places and every path asked for;
  // `extra` keeps the paths the person added so each reload asks for them again.
  loadRepos(machine, cx, add) {
    const state = (this.repoState[machine] ??= { folders: null, extra: [], loading: true, token: 0, error: null, addError: null });
    const token = ++state.token;
    state.loading = true;
    state.error = null;
    const extra = add ? [...new Set([...state.extra, add])] : state.extra;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("repo_folder.suggest", { machine, paths: extra });
      if (state.token !== token) return;
      state.loading = false;
      if (!answer.ok) {
        state[add ? "addError" : "error"] = answer.error?.message || "The check didn't run.";
      } else {
        state.extra = extra;
        const old = new Map((state.folders ?? []).map((f) => [f.path, f]));
        const first = !state.folders;
        const anyConfigured = answer.result.folders.some((f) => f.configured);
        state.folders = answer.result.folders.map((f) => ({
          ...f,
          use: (!f.problem || f.configured) && (add && f.path === add ? true : first ? (anyConfigured ? f.configured : f.repos > 0) : (old.get(f.path)?.use ?? f.configured)),
        }));
        const added = add && answer.result.folders.find((f) => f.path === add);
        state.addError = added?.problem ? `${add}: ${added.problem}` : null;
        if (add && !added?.problem) {
          this.repoInput.set_value("");
          this.repoTyped = "";
        }
      }
      cx.notify();
    });
  }

  addRepoFolder(cx) {
    const path = this.repoTyped.trim();
    const machine = this.repoMachine;
    if (!path || !this.daemonConnected() || this.repoState[machine]?.applying) return;
    this.repoState[machine] ??= { folders: null, extra: [], loading: false, token: 0, error: null, addError: null };
    this.repoState[machine].addError = null;
    this.loadRepos(machine, cx, path);
  }

  pickRepoMachine(machine, cx) {
    this.repoMachine = machine;
    if (!this.repoState[machine]) this.loadRepos(machine, cx);
    cx.notify();
  }

  async applyRepos(cx) {
    const machine = this.repoMachine;
    const state = this.repoState[machine];
    if (!state?.folders) return true;
    const chosen = state.folders.filter((f) => f.use).map((f) => f.path);
    const configured = state.folders.filter((f) => f.configured).map((f) => f.path);
    if (chosen.length === configured.length && chosen.every((p, i) => p === configured[i])) return true;
    state.applying = true;
    state.error = null;
    cx.notify();
    const answer = await daemonCall("repo_folder.set", { machine, folders: chosen });
    state.applying = false;
    if (answer.ok) {
      state.folders.forEach((f) => (f.configured = f.use));
    } else {
      state.error = answer.error?.message || "It didn't work.";
    }
    cx.notify();
    return answer.ok;
  }

  // Writes the wiring of each picked agent that differs from what the machine has now.
  async applyWiring(cx) {
    const machine = this.agentMachine;
    const state = this.agentState[machine];
    const rows = (state?.rows ?? []).filter((r) => r.use && (r.wireMcp !== r.wiring.current.mcp || r.wireSkills !== r.wiring.current.skills));
    if (!rows.length) return true;
    state.applying = true;
    rows.forEach((r) => (r.wireError = null));
    cx.notify();
    let ok = true;
    for (const r of rows) {
      const answer = await daemonCall("agent.wire", { machine, agent: r.command, mcp: r.wireMcp, skills: r.wireSkills });
      if (!answer.ok) {
        r.wireError = answer.error?.message || "It didn't work.";
        ok = false;
        break;
      }
      r.wiring = { ...r.wiring, current: { mcp: r.wireMcp, skills: r.wireSkills } };
    }
    state.applying = false;
    cx.notify();
    return ok;
  }

  go(page, cx) {
    this.page = Math.max(1, Math.min(PAGES, page));
    cx.notify();
  }

  done(outcome) {
    setShared("frame.welcomed", outcome);
    closeOverlay(props().overlay);
  }

  start() {
    this.done("finished");
    if (spaces().length === 0) run("space.new");
  }

  setAppearance(value, cx) {
    this.appearance = value;
    cx.spawn(async (cx) => {
      const file = `${appHome()}/settings.json`;
      for (let i = 0; i < 3; i++) {
        const raw = await readTextFile(file);
        let p = {};
        try {
          p = raw ? JSON.parse(raw) : {};
        } catch {
          return;
        }
        if (value === null) delete p.appearance;
        else p.appearance = value;
        try {
          await writeTextFile(file, JSON.stringify(p, null, 2) + "\n", raw);
          break;
        } catch {}
      }
      cx.notify();
    });
    cx.notify();
  }

  // The panels picked: the tab bar shows a button for each.
  panels() {
    return shared("workspace.panels") ?? PANELS.map((p) => p.id);
  }

  togglePanel(id) {
    const on = this.panels().includes(id);
    const next = on ? this.panels().filter((x) => x !== id) : [...this.panels(), id];
    setShared("workspace.panels", next);
    const L = layout();
    if (!find(L, "panel")) return;
    if (on) {
      if (find(L, "panel-body")?.active === id || next.length === 0) run("layout.hide", { id: "panel" });
    } else {
      run("layout.select", { stack: "panel-body", child: id });
      run("layout.show", { id: "panel" });
    }
  }

  // Pieces -------------------------------------------------------------

  para(t, text) {
    return div().w_full().text_size(13).line_height("20px").text_color(t.muted).child(text);
  }

  title(t, text, sub) {
    return v_flex()
      .gap(6)
      .child(div().text_size(18).font_semibold().text_color(t.foreground).child(text))
      .when(Boolean(sub), (el) => el.child(this.para(t, sub)));
  }

  button(t, id, label, primary, onClick, icon) {
    return h_flex()
      .id(id)
      .h(34)
      .px(14)
      .gap(8)
      .items_center()
      .rounded(9)
      .cursor_pointer()
      .text_size(13)
      .font_medium()
      .when(primary, (el) => el.bg(t.solid).text_color(t.solid_foreground).hover((s) => s.opacity(0.88)))
      .when(!primary, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground).bg(t.hover)))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click(onClick)
      .child(label)
      .when(Boolean(icon), (el) => el.child(svg(I(icon)).size(14)));
  }

  segment(t, items, now, onPick) {
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.chrome)
      .children(
        items.map(([value, label]) =>
          div()
            .id(`w-seg-${label}`)
            .px(11)
            .py(4)
            .rounded(6)
            .text_size(12.5)
            .cursor_pointer()
            .when(now === value, (el) => el.bg(t.popover).text_color(t.foreground).border_1().border_color(t.border).shadow_sm())
            .when(now !== value, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground)))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => onPick(value, cx))
            .child(label),
        ),
      );
  }

  sizeControl(t) {
    const step = (id, label, cmd) =>
      div()
        .id(id)
        .w(28)
        .h(26)
        .rounded(6)
        .flex()
        .items_center()
        .justify_center()
        .text_size(14)
        .text_color(t.muted)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click(() => run(cmd))
        .child(label);
    return h_flex()
      .p(2)
      .gap(2)
      .items_center()
      .rounded(8)
      .border_1()
      .border_color(t.border)
      .bg(t.chrome)
      .child(step("w-zoom-out", "\u2212", "app.zoom_out"))
      .child(div().w(44).text_size(12.5).text_color(t.foreground).flex().justify_center().child(`${Math.round((settings().zoom ?? 1) * 100)}%`))
      .child(step("w-zoom-in", "+", "app.zoom_in"));
  }

  feature(t, icon, title, body) {
    return h_flex()
      .gap(12)
      .items_start()
      .child(div().flex_none().w(32).h(32).rounded(9).bg(t.raised).border_1().border_color(t.border).flex().items_center().justify_center().child(svg(I(icon)).size(16).text_color(t.accent)))
      .child(v_flex().flex_1().min_w(0).gap(3).child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(title)).child(this.para(t, body)));
  }

  copyLine(t, text, id = "w-copy") {
    const copied = this.copied === id;
    return v_flex()
      .gap(10)
      .p(12)
      .rounded(10)
      .bg(t.background)
      .border_1()
      .border_color(t.input)
      .child(div().text_size(13).line_height("20px").text_color(t.foreground).child(text))
      .child(
        h_flex().child(
          div()
            .id(id)
            .px(12)
            .py(5)
            .rounded(7)
            .cursor_pointer()
            .text_size(12.5)
            .font_medium()
            .bg(copied ? t.ansi2 + "22" : t.raised)
            .text_color(copied ? t.ansi2 : t.foreground)
            .border_1()
            .border_color(t.border)
            .hover((s) => s.bg(t.hover))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => {
              cx.write_to_clipboard(text);
              this.copied = id;
              cx.notify();
            })
            .child(copied ? "Copied" : "Copy"),
        ),
      );
  }

  comingFromHive(t) {
    return v_flex()
      .gap(12)
      .p(16)
      .rounded(12)
      .border_1()
      .border_color(t.border)
      .bg(t.raised)
      .child(
        h_flex()
          .gap(10)
          .items_center()
          .child(svg(I("terminal")).size(16).text_color(t.muted))
          .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child("Coming from Hive?")),
      )
      .child(this.para(t, "Ktrlr doesn\u2019t read Hive\u2019s config, and nothing in Hive changes. Same idea as before: sessions, tasks and agents."))
      .child(this.para(t, "Want your agents and session rules carried over? Give your agent this line:"))
      .child(this.copyLine(t, MIGRATE, "w-migrate-copy"));
  }

  // Pages ---------------------------------------------------------------

  pageOne(t) {
    return v_flex()
      .gap(18)
      .child(this.title(t, "A control plane for your coding agents", "Ktrlr runs your agents in sessions: a checkout, its agents and terminals, its changes and tasks, on this computer and your others. Agents run in the background, so closing Ktrlr, updating it or a crash doesn\u2019t stop them. Open it again and everything is where you left it."))
      .child(this.feature(t, "bot", "Agents tell you when they need you", "A ring while one works, \u201cNeeds you\u201d when it asks something, a sound when it finishes."))
      .child(this.feature(t, "messages", "Agents can start helpers", "They show up under the agent that started them. Click one to watch it."))
      .child(this.feature(t, "layers", "Your other machines, in the same window", "Sessions on a server or a Mac mini keep going even while this laptop sleeps."))
      .child(div().h(1).bg(t.border))
      .child(h_flex().gap(10).items_center().child(div().w(84).text_size(13).text_color(t.muted).child("Appearance")).child(this.segment(t, APPEARANCES, this.appearance, (v, cx) => this.setAppearance(v, cx))))
      .child(h_flex().gap(10).items_center().child(div().w(84).text_size(13).text_color(t.muted).child("Size")).child(this.sizeControl(t)));
  }

  pageHive(t) {
    return v_flex()
      .gap(18)
      .child(this.title(t, "Bring your Hive setup", "If you used Hive before, your agents and session rules can come along."))
      .child(this.comingFromHive(t));
  }

  checkbox(t, id, on, enabled, onToggle) {
    return div()
      .id(id)
      .flex_none()
      .w(16)
      .h(16)
      .rounded(4)
      .border_1()
      .border_color(on ? t.accent : enabled ? t.input : t.dim)
      .when(on, (el) => el.bg(t.accent))
      .flex()
      .items_center()
      .justify_center()
      .opacity(enabled ? 1 : 0.4)
      .when(enabled, (el) => el.cursor_pointer().on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click((_e, cx) => onToggle(cx)))
      .when(on, (el) => el.child(svg(I("check")).size(11).text_color(t.accent_foreground)));
  }

  radio(t, id, on, enabled, onPick) {
    return div()
      .id(id)
      .flex_none()
      .w(16)
      .h(16)
      .rounded(8)
      .border_1()
      .border_color(on ? t.accent : t.input)
      .flex()
      .items_center()
      .justify_center()
      .opacity(enabled ? 1 : 0.4)
      .tooltip(enabled ? "Default for new sessions" : "Pick this agent first")
      .when(enabled, (el) => el.cursor_pointer().on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click((_e, cx) => onPick(cx)))
      .when(on, (el) => el.child(div().w(8).h(8).rounded(4).bg(t.accent)));
  }

  agentRow(t, machine, state, r) {
    const levels = r.levels.length > 0;
    const flags = r.levels.find((l) => l.level === r.level)?.flags ?? [];
    const detail = r.error ?? (levels ? (flags.length ? flags.join(" ") : "No flags added: it asks before it edits or runs anything") : r.path);
    const locked = state.applying;
    const levelSegment = this.segment(t, r.levels.map((l) => [l.level, LEVEL_LABELS[l.level] ?? l.level]), r.level, (v, cx) => {
      r.level = v;
      r.error = null;
      cx.notify();
    }).when(!r.use || locked, (el) => el.opacity(0.4));
    return h_flex()
      .id(`w-agent-${r.key}`)
      .gap(10)
      .items_start()
      .child(div().pt(2).child(this.radio(t, `w-agent-default-${r.key}`, state.default === r.key && r.use, r.use && !locked, (cx) => {
        state.default = r.key;
        cx.notify();
      })))
      .child(div().pt(2).child(this.checkbox(t, `w-agent-use-${r.key}`, r.use, !locked, (cx) => {
        r.use = !r.use;
        if (r.use && !state.default) state.default = r.key;
        if (!r.use && state.default === r.key) state.default = state.rows.find((x) => x.use)?.key ?? null;
        cx.notify();
      })))
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(3)
          .child(div().h(20).text_size(13.5).font_semibold().text_color(t.foreground).opacity(r.use ? 1 : 0.6).child(r.name))
          .child(div().min_h(17).text_size(12).line_height("17px").text_color(r.error ? t.blocked : t.dim).child(detail)),
      )
      .child(
        div()
          .flex_none()
          .when(!levels, (el) => el.tooltip(`No permission levels for ${r.name}`))
          .child(levels ? levelSegment : div().h(30).px(11).flex().items_center().rounded(8).border_1().border_color(t.border).opacity(0.4).text_size(12.5).text_color(t.muted).child("No levels")),
      );
  }

  wireRow(t, state, r) {
    const locked = state.applying;
    const box = (key, field, label, can, why) =>
      h_flex()
        .gap(8)
        .items_center()
        .when(!can, (el) => el.tooltip(why))
        .opacity(can ? 1 : 0.4)
        .child(this.checkbox(t, `w-wire-${key}-${r.key}`, r[field], can && !locked, (cx) => {
          r[field] = !r[field];
          r.wireError = null;
          cx.notify();
        }))
        .child(div().text_size(13).text_color(t.foreground).child(label));
    return v_flex()
      .gap(4)
      .child(
        h_flex()
          .gap(16)
          .items_center()
          .child(div().w(110).flex_none().text_size(13.5).font_semibold().text_color(t.foreground).child(r.name))
          .child(div().w(120).flex_none().child(box("mcp", "wireMcp", "ktrl tools", r.wiring.mcp, `${r.name} takes MCP servers only from its own config`)))
          .child(div().child(box("skills", "wireSkills", "Skills", r.wiring.skills, `${r.name} takes skills only from files in the checkout`))),
      )
      .when(Boolean(r.wireError), (el) => el.child(div().text_size(12).line_height("17px").text_color(t.blocked).child(r.wireError)));
  }

  pageConnect(t) {
    const machines = this.connectedMachines();
    const machine = machines.includes(this.agentMachine) ? this.agentMachine : "local";
    const state = this.agentState[machine];
    const rows = (state?.rows ?? []).filter((r) => r.use);
    return v_flex()
      .gap(16)
      .child(this.title(t, "Let your agents drive Ktrlr", `They get ktrl's tools (sessions, tasks, Drive) and the Ktrlr skills in every session Ktrlr starts${machine === "local" ? "" : ` on ${machine}`}.`))
      .child(
        v_flex()
          .gap(14)
          .opacity(state?.applying ? 0.5 : 1)
          .when(rows.length === 0, (el) => el.child(div().h(40).text_size(13).text_color(t.muted).child("No agents picked. Go back to pick one, or skip this.")))
          .children(rows.map((r) => this.wireRow(t, state, r))),
      )
      .child(this.para(t, "That means sessions from the new-session dialog, ktrl session create and tasks. Agents started from the new-tab menu in a plain terminal, and rule terminals, do not get it."))
      .child(this.para(t, "It is added when a session starts. Your ~/.claude and ~/.codex are not touched."));
  }

  repoRow(t, state, f) {
    const usable = !f.problem || f.configured;
    const broken = Boolean(f.problem);
    return h_flex()
      .id(`w-repo-${f.path}`)
      .h(28)
      .gap(10)
      .items_center()
      .child(this.checkbox(t, `w-repo-use-${f.path}`, f.use, usable && !state.applying, (cx) => {
        f.use = !f.use;
        state.error = null;
        cx.notify();
      }))
      .child(div().flex_1().min_w(0).truncate().text_size(13).text_color(usable ? t.foreground : t.muted).opacity(usable ? 1 : 0.6).child(f.path))
      .child(div().flex_none().text_size(12).text_color(!broken ? t.dim : f.configured ? t.ansi3 : t.muted).opacity(usable ? 1 : 0.6).child(broken ? f.problem : `${f.repos} ${f.repos === 1 ? "repo" : "repos"}`));
  }

  pageRepos(t) {
    const machines = this.connectedMachines();
    const machine = machines.includes(this.repoMachine) ? this.repoMachine : "local";
    const state = this.repoState[machine];
    const waiting = !this.daemonConnected();
    const loading = waiting || !state || state.loading || state.applying;
    const folders = waiting ? [] : (state?.folders ?? []);
    const used = folders.filter((f) => f.use);
    const names = used.flatMap((f) => f.names);
    const total = used.reduce((n, f) => n + f.repos, 0);
    const shown = names.slice(0, 5);
    const typed = this.repoTyped.trim().length > 0;
    return v_flex()
      .gap(16)
      .child(
        h_flex()
          .gap(12)
          .items_start()
          .child(div().flex_1().min_w(0).child(this.title(t, "Where are your repos?", "Folders that hold your git checkouts. New sessions list every repo inside them. With none ticked, new sessions only offer repos you add by path.")))
          .when(machines.length > 0, (el) =>
            el.child(this.segment(t, [["local", "This computer"], ...machines.map((m) => [m, m])], machine, (v, cx) => this.pickRepoMachine(v, cx)).flex_none()),
          ),
      )
      .child(
        v_flex()
          .gap(4)
          .opacity(loading ? 0.5 : 1)
          .when(waiting, (el) => el.child(div().h(28).text_size(13).text_color(t.muted).child("Waiting for the ktrl daemon...")))
          .when(!waiting && !state?.folders, (el) => el.child(div().h(28).text_size(13).text_color(t.muted).child("Looking for repo folders...")))
          .when(!waiting && state?.folders && folders.length === 0, (el) => el.child(div().h(28).text_size(13).text_color(t.muted).child("No folders with repos found in the usual places. Add one below.")))
          .children(folders.map((f) => this.repoRow(t, state, f))),
      )
      .child(
        h_flex()
          .gap(8)
          .child(
            Input.new(this.repoInput)
              .flex_1()
              .h(34)
              .px(10)
              .gap(6)
              .items_center()
              .rounded(8)
              .border_1()
              .border_color(this.repoInputFocused ? t.accent : t.input)
              .bg(t.background)
              .text_size(13)
              .text_color(t.foreground),
          )
          .child(this.button(t, "w-repo-add", "Add", false, (_e, cx) => this.addRepoFolder(cx)).opacity(typed && !waiting ? 1 : 0.4)),
      )
      .child(div().min_h(17).text_size(12).line_height("17px").text_color(t.blocked).child(state?.addError ?? state?.error ?? ""))
      .child(div().min_h(17).text_size(12).line_height("17px").text_color(t.dim).opacity(shown.length ? 1 : 0.5).child(shown.length ? `Found: ${shown.join(", ")}${total > shown.length ? `, +${total - shown.length}` : ""}` : "No repos in the ticked folders"));
  }

  pageFeatures(t) {
    return v_flex().gap(22).child(this.pageOne(t)).child(div().h(1).bg(t.border)).child(this.pageThree(t));
  }

  pageLast(t) {
    return v_flex().gap(22).child(this.pageFour(t)).child(div().h(1).bg(t.border)).child(this.pageMachines(t));
  }

  pageAgents(t) {
    const machines = this.connectedMachines();
    const machine = machines.includes(this.agentMachine) ? this.agentMachine : "local";
    const state = this.agentState[machine];
    const daemon = updates().daemon;
    const waiting = !this.daemonConnected();
    const loading = waiting || !state || state.loading || state.applying;
    const rows = state?.rows;
    return v_flex()
      .gap(16)
      .child(
        h_flex()
          .gap(12)
          .items_start()
          .child(div().flex_1().min_w(0).child(this.title(t, "Which agents do you use?", "Ktrlr starts these in your sessions. Pick the ones you use and how much each may do without asking.")))
          .when(machines.length > 0, (el) =>
            el.child(this.segment(t, [["local", "This computer"], ...machines.map((m) => [m, m])], machine, (v, cx) => this.pickAgentMachine(v, cx)).flex_none()),
          ),
      )
      .child(
        h_flex()
          .gap(12)
          .items_center()
          .h(56)
          .px(12)
          .rounded(10)
          .border_1()
          .border_color(t.border)
          .bg(t.raised)
          .opacity(this.hiveFound && !waiting ? 1 : 0.5)
          .child(div().flex_1().min_w(0).text_size(13).text_color(t.foreground).child(this.hiveFound === null || waiting ? "Looking for a Hive setup..." : this.hiveFound ? "Found a Hive setup -- import it first?" : "No Hive setup on this machine"))
          .child(this.button(t, "w-hive-banner", "Import", false, (_e, cx) => this.hiveFound && this.go(PAGE_HIVE, cx)).opacity(this.hiveFound ? 1 : 0.4)),
      )
      .child(
        v_flex()
          .gap(14)
          .opacity(loading ? 0.5 : 1)
          .when(waiting, (el) =>
            el.child(
              h_flex().h(40).gap(8).items_center()
                .when(daemon?.state !== "failed", (row) => row.child(svg("mods/workspace-chrome/spinner.svg").size(12).text_color(t.working).spin(900)))
                .child(div().text_size(13).text_color(t.muted).child(daemon?.state === "failed" ? `The ktrl daemon did not start${daemon.error ? `: ${daemon.error}` : "."}` : "Waiting for the ktrl daemon...")),
            ),
          )
          .when(!waiting && !rows, (el) => el.child(div().h(40).text_size(13).text_color(t.muted).child("Looking for agents...")))
          .when(!waiting && Boolean(rows) && rows.length === 0, (el) => el.child(div().text_size(13).text_color(t.muted).child(`No supported agents found on ${machine === "local" ? "this computer" : machine}.`)))
          .children(waiting ? [] : (rows ?? []).map((r) => this.agentRow(t, machine, state, r))),
      )
      .when(!waiting && Boolean(state?.error), (el) => el.child(div().text_size(12.5).line_height("17px").text_color(t.blocked).child(state.error)))
      .child(div().text_size(12).text_color(t.dim).child("The filled circle is the default for new sessions. Only agents found on the machine show."));
  }

  machineRow(t, icon, name, note, ok) {
    return h_flex()
      .h(42)
      .px(12)
      .gap(10)
      .items_center()
      .border_b(1)
      .border_color(t.border)
      .child(svg(W(icon)).size(15).text_color(t.muted))
      .child(div().flex_1().min_w(0).truncate().text_size(13).text_color(t.foreground).child(name))
      .child(div().text_size(12).text_color(t.dim).child(note))
      .child(div().w(8).h(8).rounded(4).bg(ok ? t.ansi2 : t.dim));
  }

  pageMachines(t) {
    return v_flex()
      .gap(18)
      .child(this.title(t, "Add your other machines", "Pick a host from your ssh config. Ktrlr connects, installs what it needs there, and lists that machine in the sidebar with its own sessions."))
      .child(
        v_flex()
          .rounded(12)
          .border_1()
          .border_color(t.border)
          .bg(t.background)
          .overflow_hidden()
          .child(this.machineRow(t, "monitor", "This computer", "here", true))
          .children(this.machines.map((m) => v_flex()
            .child(this.machineRow(t, "server", m.name, m.state === "connected" ? "connected" : (m.state ?? "offline").replace(/_/g, " "), m.state === "connected"))
            .when(m.state === "needs_login", el => el.child(v_flex().p(12).gap(6)
              .child(div().text_size(12).text_color(t.blocked).child("needs a login: run"))
              .child(this.copyLine(t, `hc machine login ${m.name}`, `w-login-copy-${m.name}`))))))
          .child(
            h_flex()
              .id("w-add-machine")
              .h(42)
              .px(12)
              .gap(10)
              .items_center()
              .cursor_pointer()
              .text_size(13)
              .text_color(t.accent)
              .hover((s) => s.bg(t.hover))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click(() => run("mod.open", { name: "machine-add" }))
              .child(svg(W("plus")).size(15))
              .child("Add a machine"),
          ),
      )
      .child(this.para(t, "Not now? Add machine is in the machine menu at the bottom of the sidebar."));
  }

  panelCard(t, p) {
    const on = this.panels().includes(p.id);
    return h_flex()
      .id(`w-panel-${p.id}`)
      .p(12)
      .gap(12)
      .items_start()
      .rounded(12)
      .border_1()
      .border_color(on ? t.accent : t.input)
      .when(on, (el) => el.bg(t.accent + "10"))
      .cursor_pointer()
      .hover((s) => s.border_color(on ? t.accent : t.ring))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => {
        this.togglePanel(p.id);
        cx.notify();
      })
      .child(div().flex_none().w(32).h(32).rounded(9).bg(t.raised).border_1().border_color(t.border).flex().items_center().justify_center().child(svg(W(p.icon)).size(16).text_color(t.foreground)))
      .child(
        v_flex()
          .flex_1()
          .min_w(0)
          .gap(4)
          .child(
            h_flex()
              .gap(8)
              .items_center()
              .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child(p.title))
              .child(div().px(6).py(0.5).rounded(5).bg(t.hover).text_size(11).text_color(t.dim).child(`mods/${p.id}`)),
          )
          .child(this.para(t, p.about)),
      )
      .child(
        div()
          .flex_none()
          .mt(4)
          .w(34)
          .h(20)
          .rounded(10)
          .p(2)
          .bg(on ? t.accent : t.input)
          .flex()
          .when(on, (el) => el.justify_end())
          .child(div().w(16).h(16).rounded(8).bg(on ? t.accent_foreground : t.muted)),
      );
  }

  pageThree(t) {
    // The first look at this page asks: nothing is picked yet (skipping the
    // welcome leaves both on).
    if (shared("workspace.panels") === undefined || shared("workspace.panels") === null) setShared("workspace.panels", []);
    return v_flex()
      .gap(14)
      .child(this.title(t, "Choose your panels", "Ktrlr comes with a couple of panels. Turn one on and it appears beside your terminals. Drag this window aside to see it. Later, the buttons in the tab bar open and close them."))
      .children(PANELS.map((p) => this.panelCard(t, p)))
      .child(
        h_flex()
          .gap(10)
          .items_start()
          .p(12)
          .rounded(10)
          .bg(t.raised)
          .child(this.para(t, "Ask your agent for a board of your agents, your pull requests, a cost meter, or the sidebar on the right. Not sure what's possible? Ask it that too.")),
      );
  }

  pageFour(t) {
    const pal = bound("app.palette");
    return v_flex()
      .gap(16)
      .when(Boolean(pal), (el) =>
        el.child(
          h_flex()
            .gap(12)
            .items_center()
            .p(12)
            .rounded(10)
            .border_1()
            .border_color(t.accent)
            .bg(t.accent + "10")
            .child(div().flex_none().px(8).py(3).rounded(6).border_1().border_color(t.border).bg(t.raised).text_size(13).font_semibold().text_color(t.foreground).child(pal))
            .child(
              v_flex()
                .flex_1()
                .min_w(0)
                .gap(2)
                .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child("One key opens everything"))
                .child(this.para(t, "It opens the command palette, with every action by name and its key. It works the same in every layout.")),
            ),
        ),
      )
      .child(this.title(t, "Make it yours", "Every part of this window is a layout or a mod: plain files your agent can change or add to. Give it this line to start:"))
      .child(this.copyLine(t, ASK))
      .child(this.para(t, "Then ask for anything: \u201cmove the sidebar to the right\u201d, \u201ca panel with my pull requests\u201d."))
      .child(
        v_flex()
          .gap(6)
          .p(12)
          .rounded(10)
          .bg(t.raised)
          .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child("Your agents can drive Ktrlr too"))
          .child(this.para(t, "ktrl is Ktrlr\u2019s command line, and ktrl mcp serves the same tools to agents. With it an agent starts sessions, files tasks and reads Drive for you. Run ktrl --help in any terminal.")),
      )
      .child(
        v_flex()
          .gap(10)
          .p(12)
          .rounded(10)
          .bg(t.raised)
          .child(div().text_size(13.5).font_semibold().text_color(t.foreground).child("Pages across the top"))
          .child(this.para(t, "Each tab up top is a page with its own sidebar. Settings \u203a Features turns more on. A page is a layout file: your agent can copy one and change anything.")),
      )
      .child(
        h_flex()
          .gap(6)
          .items_center()
          .text_size(13)
          .child(div().text_color(t.muted).child("Questions or ideas?"))
          .child(div().id("w-discord").text_color(t.accent).cursor_pointer().hover((s) => s.underline()).on_click((_e, cx) => cx.open_url(DISCORD)).child("Join the Discord")),
      );
  }

  render() {
    const t = theme();
    const dots = h_flex()
      .gap(5)
      .children([...Array(PAGES)].map((_, i) => i + 1).map((p) => div().w(p === this.page ? 16 : 6).h(6).rounded(3).bg(p === this.page ? t.foreground : t.input)));
    return v_flex()
      .id("welcome")
      .track_focus(this.handle)
      .size_full()
      .bg(t.popover)
      .on_key_down((e, cx) => {
        const k = e.key;
        const m = e.modifiers;
        if (k === "escape") return this.done("skipped");
        if (this.repoInputFocused && this.page === 3) return;
        if (m.control || m.alt || m.platform) return;
        if (k === "enter" || k === "right") {
          if (this.page === PAGES) return k === "enter" ? this.start() : undefined;
          this.next(cx);
        } else if (k === "left") this.go(this.page - 1, cx);
        else return;
        cx.stop_propagation();
      })
      .child(
        h_flex()
          .flex_none()
          .h(52)
          // Only the header drags the window, and only it shows the grab hand.
          .cursor_grab()
          .pl(20)
          .pr(12)
          .gap(10)
          .items_center()
          .border_b(1)
          .border_color(t.border)
          .child(image("frame/welcome/ktrlr.png").w(24).h(24).rounded(6).flex_none())
          .child(div().text_size(14).font_semibold().text_color(t.foreground).child("Welcome to Ktrlr"))
          .child(div().px(6).py(0.5).rounded(5).border_1().border_color(t.input).text_color(t.muted).text_size(10.5).font_semibold().child("BETA"))
          .child(div().flex_1())
          .child(div().text_size(11.5).text_color(t.dim).child("Drag to move"))
          .child(
            div()
              .id("w-close")
              .w(26)
              .h(26)
              .rounded(7)
              .flex()
              .items_center()
              .justify_center()
              .text_color(t.muted)
              .cursor_pointer()
              .hover((s) => s.bg(t.hover).text_color(t.foreground))
              .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
              .on_click(() => this.done("skipped"))
              .child(svg(W("x")).size(14)),
          ),
      )
      // A bar that always shows: a page taller than the window should look it.
      .child(
        div()
          .relative()
          .flex_1()
          .min_h(0)
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .child(
            div()
              .id("w-body")
              .size_full()
              .overflow_y_scroll()
              // Padding inside, not on the scroll area: there it counts as
              // content and a page that fits still shows a bar.
              .child(div().px(22).pt(22).pb(20).child([this.pageAgents, this.pageConnect, this.pageRepos, this.pageFeatures, this.pageHive, this.pageLast][this.page - 1].call(this, t))),
          )
          .child(Scrollbar.vertical("w-body").mode("always").absolute().inset_0()),
      )
      .child(
        h_flex()
          .flex_none()
          .px(16)
          .py(12)
          .gap(6)
          .items_center()
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .border_t(1)
          .border_color(t.border)
          .child(div().pl(6).child(dots))
          .child(div().flex_1())
          .when(this.page > 1, (el) => el.child(this.button(t, "w-back", "Back", false, (_e, cx) => this.go(this.page - 1, cx))))
          .child(
            this.page < PAGES
              ? this.button(t, "w-next", "Next", true, (_e, cx) => this.next(cx), "arrow-right").opacity(this.page === 1 && !this.daemonConnected() ? 0.4 : 1)
              : this.button(t, "w-start", spaces().length ? "Done" : "Open a terminal", true, () => this.start(), "arrow-right"),
          ),
      );
  }
}
