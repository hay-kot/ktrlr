// First-run welcome over the live app; records finished/skipped in frame.welcomed.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, InputState, Input, Switch } from "gpui-base";
import { inkOn, spaces, run, theme, props, closeOverlay, setShared, appHome, readTextFile, writeTextFile, settings, keys, window, daemonCall, daemonMachines, knownAgents, updates, nextCommand, features, SwitchFace, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

const I = (name) => `frame/welcome/${name}.svg`;
const W = (name) => `icons/ui/${name}.svg`;
const PAGES = 6;
const PAGE_HIVE = 5;
// The last step that saves through the daemon.
const PAGE_REPOS = 3;
const LEVEL_LABELS = { ask: "Ask", auto: "Auto-edit", full: "Full access" };
const ASK = "Read ~/.config/ktrlr/AGENTS.md, then tell me what you can change in Ktrlr.";
const DISCORD = "https://discord.gg/MbjyQj9fGa";
// What step 5 ticks first: the groups that make a working setup. Drive, agent workspaces and look are opt-in.
const HIVE_DEFAULT_GROUPS = ["repo_folders", "agents", "rules"];
const APPEARANCES = [
  [null, "System"],
  ["light", "Light"],
  ["dark", "Dark"],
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

export default class Welcome extends View {
  init(_props, cx) {
    this.page = 1;
    this.checks = {};
    this.copied = null;
    this.appearance = null;
    this.agentMachine = "local";
    this.agentState = {};
    this.catalog = null;
    this.hiveFound = null;
    this.hiveMachine = "local";
    this.hiveState = {};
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
    this.userState = {};
    this.userInputFocused = false;
    this.userInput = InputState.new({ placeholder: "Your name" });
    this.userInput.on("change", (_e, cx) => {
      const state = this.userState[this.agentMachineShown()];
      if (state) {
        state.typed = this.userInput.value();
        state.error = null;
      }
      cx.notify();
    });
    this.userInput.on("submit", (_e, cx) => this.next(cx));
    this.userInput.on("focus", (_e, cx) => {
      this.userInputFocused = true;
      cx.notify();
    });
    this.userInput.on("blur", (_e, cx) => {
      this.userInputFocused = false;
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
      cx.notify();
    });
    // On a first launch the daemon is still starting: ask it nothing until it is
    // connected, and stop watching once it has been asked.
    const startWhenConnected = (cx) => {
      if (this.started) return;
      if (!this.daemonConnected()) return cx.notify();
      this.started = true;
      this.loadUser("local", cx);
      this.loadAgents("local", cx);
      this.loadRepos("local", cx);
      this.loadHive("local", cx);
    };
    startWhenConnected(cx);
    cx.timer.every(500, startWhenConnected);
    // `ktrlr do frame-welcome.next` / `.back` act as Enter and Left, and `.import` as step 5's
    // Import selected, so an agent can walk the steps.
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        if (command === "next") this.page === PAGES ? this.start() : this.next(cx);
        else if (command === "back") this.go(this.page - 1, cx);
        else if (command === "import" && this.page === PAGE_HIVE) this.importIfReady(cx);
      }
    });
  }

  // Agents (step 1) ----------------------------------------------------

  daemonConnected() {
    return updates().daemon?.state === "connected";
  }

  // Why Next can't act now, or null. Steps 1-3 save through the daemon, so they wait for it.
  nextBlocked() {
    if (this.page > PAGE_REPOS) return null;
    const daemon = updates().daemon;
    if (daemon?.state === "failed") return `The ktrl daemon did not start${daemon.error ? `: ${daemon.error}` : "."}`;
    if (daemon?.state !== "connected") return `Waiting for the ktrl daemon (${daemon?.state || "not started"})...`;
    if (this.agentState[this.agentMachine]?.applying || this.userState[this.agentMachine]?.applying || this.repoState[this.repoMachine]?.applying) return "Saving...";
    return null;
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
    if (!this.userState[machine]) this.loadUser(machine, cx);
    this.userInput.set_value(this.userState[machine]?.typed ?? "");
    cx.notify();
  }

  agentMachineShown() {
    return this.connectedMachines().includes(this.agentMachine) ? this.agentMachine : "local";
  }

  // The daemon's user names the person behind every memory and keeps private ones apart. Until
  // someone confirms it, daemon.json has no `user` and the daemon falls back to the login name.
  loadUser(machine, cx) {
    const state = (this.userState[machine] ??= { user: null, configured: false, typed: undefined, loading: true, error: null });
    cx.spawn(async (cx) => {
      try {
        const answer = await daemonCall("user.show", { machine });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon didn't answer.");
        Object.assign(state, { user: answer.result.user, configured: answer.result.configured });
        if (state.typed === undefined) {
          state.typed = answer.result.user;
          if (this.agentMachineShown() === machine) this.userInput.set_value(state.typed);
        }
      } catch (e) {
        state.error = String(e?.message ?? e);
      }
      state.loading = false;
      cx.notify();
    });
  }

  // Writes the name when it changed or daemon.json has none yet, so Next confirms the login name.
  async applyUser(cx) {
    const state = this.userState[this.agentMachineShown()];
    if (!state || state.user === null || state.applying) return !state?.applying;
    const name = (state.typed ?? "").trim();
    if (state.configured && name === state.user) return true;
    if (!name) {
      state.error = "Give a name, so your private memories stay yours.";
      cx.notify();
      return false;
    }
    state.applying = true;
    state.error = null;
    cx.notify();
    const answer = await daemonCall("user.set", { machine: this.agentMachineShown(), user: name });
    state.applying = false;
    if (answer.ok) Object.assign(state, { user: answer.result.user, configured: true, typed: answer.result.user });
    else state.error = answer.error?.message || "It didn't work.";
    cx.notify();
    return answer.ok;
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
    const apply = { 1: async () => (await this.applyUser(cx)) && (await this.applyAgents(cx)), 2: () => this.applyWiring(cx), 3: () => this.applyRepos(cx) }[this.page];
    if (!apply) return this.go(this.page + 1, cx);
    if (this.nextBlocked()) return;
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

  // Hive (step 5) ------------------------------------------------------

  loadHive(machine, cx) {
    const state = (this.hiveState[machine] ??= { inv: null, picked: null, loading: true, token: 0, error: null, importing: false, result: null });
    const token = ++state.token;
    state.loading = true;
    state.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("hive.inventory", { machine });
      if (state.token !== token) return;
      state.loading = false;
      if (answer.ok) {
        state.inv = answer.result;
        state.picked ??= new Set(answer.result.groups.filter((g) => g.available && HIVE_DEFAULT_GROUPS.includes(g.key)).map((g) => g.key));
      } else {
        state.error = answer.error?.message || "Hive's config could not be read.";
      }
      if (machine === "local") this.hiveFound = Boolean(answer.ok && answer.result.found);
      cx.notify();
    });
  }

  hiveMachineShown() {
    return this.connectedMachines().includes(this.hiveMachine) ? this.hiveMachine : "local";
  }

  hiveImportable(machine) {
    const state = this.hiveState[machine];
    return Boolean(state?.inv?.found) && !state.loading && !state.importing && [...state.picked].some((k) => k !== "look" || machine === "local");
  }

  importIfReady(cx) {
    const machine = this.hiveMachineShown();
    if (this.daemonConnected() && this.hiveImportable(machine)) this.importHive(machine, cx);
  }

  pickHiveMachine(machine, cx) {
    this.hiveMachine = machine;
    if (!this.hiveState[machine]) this.loadHive(machine, cx);
    cx.notify();
  }

  // Imports the picked groups into the machine's daemon, and the look into this app's
  // settings; then steps 1 and 3 ask again, so they show what came in.
  importHive(machine, cx) {
    const state = this.hiveState[machine];
    const groups = [...state.picked].filter((k) => k !== "look");
    const look = state.picked.has("look") && machine === "local";
    const title = (key) => state.inv.groups.find((g) => g.key === key)?.title ?? key;
    state.importing = true;
    state.error = null;
    state.result = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const lines = [];
      if (groups.length) {
        const answer = await daemonCall("hive.import", { machine, groups });
        if (!answer.ok) {
          state.error = answer.error?.message || "The import didn't run; nothing changed.";
          state.importing = false;
          return cx.notify();
        }
        for (const r of answer.result.results) {
          const counts = [[r.added, "added"], [r.kept, "kept"], [r.skipped, "skipped"]].filter(([list]) => list.length).map(([list, word]) => `${list.length} ${word}`);
          lines.push(`${title(r.key)}: ${counts.join(", ") || "nothing new"}`);
        }
        delete this.agentState[machine];
        delete this.repoState[machine];
        this.loadAgents(machine, cx);
        this.loadRepos(machine, cx);
      }
      if (look) lines.push((await this.writeLook(state.inv.look)) ? "Look: set on this computer" : "Look: settings.json could not be written");
      state.result = lines.join(". ");
      state.importing = false;
      // The previews ("1 new") describe the machine before the import.
      this.loadHive(machine, cx);
    });
  }

  async writeLook(look) {
    const file = `${appHome()}/settings.json`;
    for (let i = 0; i < 3; i++) {
      const raw = await readTextFile(file);
      let p;
      try {
        p = raw ? JSON.parse(raw) : {};
      } catch {
        return false;
      }
      if (look.appearance) p.appearance = look.appearance;
      if (look.font) p.font = look.font;
      if (look.terminal_line_height) p.terminal_line_height = look.terminal_line_height;
      try {
        await writeTextFile(file, JSON.stringify(p, null, 2) + "\n", raw);
        if (look.appearance) this.appearance = look.appearance;
        return true;
      } catch {}
    }
    return false;
  }

  go(page, cx) {
    this.page = Math.max(1, Math.min(PAGES, page));
    if (this.page === PAGES) this.runChecks(cx);
    cx.notify();
  }

  // Check (step 6) -----------------------------------------------------

  // This computer plus every machine whose link is up; the others are listed, not checked.
  checkMachines() {
    return ["local", ...this.connectedMachines()];
  }

  runChecks(cx) {
    if (!this.daemonConnected()) return;
    for (const machine of this.checkMachines()) this.runCheck(machine, cx);
  }

  // Each check has its own deadline, so one call can take seconds. The last answer
  // stays (faded) until the new one replaces it. `before` is a fix to apply first.
  runCheck(machine, cx, before) {
    const token = (this.checks[machine]?.token ?? 0) + 1;
    this.checks[machine] = { ...this.checks[machine], loading: true, token };
    cx.notify();
    cx.spawn(async (cx) => {
      let next;
      try {
        if (before) {
          const done = await before();
          if (!done.ok) throw new Error(done.error?.message || "The fix didn't work.");
        }
        const answer = await daemonCall("setup.check", { machine });
        if (!answer.ok) throw new Error(answer.error?.message || "The check didn't run.");
        next = { rows: answer.result.checks, error: null };
      } catch (e) {
        next = { rows: this.checks[machine]?.rows, error: String(e?.message ?? e) };
      }
      if (this.checks[machine]?.token !== token) return;
      this.checks[machine] = { ...next, loading: false, token };
      cx.notify();
    });
  }

  // Repos on this computer and the sessions feature on: the first thing to do is a session.
  canStartSession() {
    const sessions = features().find((f) => f.id === "sessions");
    return (sessions?.enabled ?? true) && Boolean(this.repoState.local?.folders?.some((f) => f.configured && f.repos > 0));
  }

  done(outcome) {
    setShared("frame.welcomed", outcome);
    closeOverlay(props().overlay);
  }

  start() {
    const session = this.canStartSession();
    this.done("finished");
    if (session) run("session.new");
    else if (spaces().length === 0) run("space.new");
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

  // Pieces -------------------------------------------------------------

  para(t, text) {
    return div().w_full().text_size(TEXT.field).line_height("20px").text_color(t.muted).child(text);
  }

  title(t, text, sub) {
    return v_flex()
      .gap(6)
      .child(div().text_size(TEXT.heading).font_semibold().text_color(t.foreground).child(text))
      .when(Boolean(sub), (el) => el.child(this.para(t, sub)));
  }

  // The dialog's call to action is the warm accent (`ui::Button`'s Primary: blocked, with inkOn text); a
  // disabled button keeps its place and reads in `dim`, not faded, so it stays legible on light themes.
  button(t, id, label, primary, onClick, icon, enabled = true) {
    return h_flex()
      .id(id)
      .h(34)
      .px(14)
      .gap(8)
      .items_center()
      .rounded(9)
      .cursor_pointer()
      .text_size(TEXT.field)
      .font_medium()
      .when(primary && enabled, (el) => el.bg(t.blocked).text_color(inkOn(t.blocked)).hover((s) => s.opacity(0.88)))
      .when(primary && !enabled, (el) => el.bg(t.raised).border_1().border_color(t.border).text_color(t.dim))
      .when(!primary && enabled, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground).bg(t.hover)))
      .when(!primary && !enabled, (el) => el.text_color(t.dim))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .when(enabled, (el) => el.on_click(onClick))
      .child(label)
      .when(Boolean(icon), (el) => el.child(svg(I(icon)).size(14)));
  }

  segment(t, items, now, onPick) {
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.chrome)
      .children(
        items.map(([value, label]) =>
          div()
            .id(`w-seg-${label}`)
            .px(11)
            .py(4)
            .rounded(RADIUS.md)
            .text_size(TEXT.body)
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
        .rounded(RADIUS.md)
        .flex()
        .items_center()
        .justify_center()
        .text_size(TEXT.title)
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
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.chrome)
      .child(step("w-zoom-out", "\u2212", "app.zoom_out"))
      .child(div().w(44).text_size(TEXT.body).text_color(t.foreground).flex().justify_center().child(`${Math.round((settings().zoom ?? 1) * 100)}%`))
      .child(step("w-zoom-in", "+", "app.zoom_in"));
  }

  copyLine(t, text, id = "w-copy") {
    const copied = this.copied === id;
    return v_flex()
      .gap(10)
      .p(12)
      .rounded(RADIUS.xl)
      .bg(t.background)
      .border_1()
      .border_color(t.input)
      .child(div().text_size(TEXT.field).line_height("20px").text_color(t.foreground).child(text))
      .child(
        h_flex().child(
          div()
            .id(id)
            .px(12)
            .py(5)
            .rounded(RADIUS.control)
            .cursor_pointer()
            .text_size(TEXT.body)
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

  // Pages ---------------------------------------------------------------

  pageHive(t) {
    const machines = this.connectedMachines();
    const machine = this.hiveMachineShown();
    const state = this.hiveState[machine];
    const waiting = !this.daemonConnected();
    const inv = waiting ? null : state?.inv;
    const found = Boolean(inv?.found);
    const where = machine === "local" ? "this computer" : machine;
    const importable = this.hiveImportable(machine);
    const sub = !inv ? "Looking for a Hive setup..." : found ? `Found ${inv.file}. Pick what to bring; nothing in Hive changes.` : `No Hive setup on ${where}, so there is nothing to bring. Go on to the next step.`;
    return v_flex()
      .gap(16)
      .child(
        h_flex()
          .gap(12)
          .items_start()
          .child(div().flex_1().min_w(0).child(this.title(t, "Bring your Hive setup", sub)))
          .when(machines.length > 0, (el) =>
            el.child(this.segment(t, [["local", "This computer"], ...machines.map((m) => [m, m])], machine, (v, cx) => this.pickHiveMachine(v, cx)).flex_none()),
          ),
      )
      .child(
        v_flex()
          .gap(4)
          .opacity(!found || state?.loading ? 0.5 : 1)
          .when(!inv, (el) => el.child(div().h(28).text_size(TEXT.field).text_color(t.muted).child(waiting ? "Waiting for the ktrl daemon..." : "Reading Hive's config...")))
          .children((inv?.groups ?? []).map((g) => this.hiveRow(t, machine, state, g, found))),
      )
      .child(div().min_h(17).text_size(TEXT.body).line_height("17px").text_color(t.dim).opacity(found ? 1 : 0.5).child(inv?.not_imported?.length ? `Not imported: ${inv.not_imported.join(", ")}.` : ""))
      .child(
        h_flex()
          .gap(12)
          .items_center()
          .child(
            div()
              .id("w-hive-result")
              .flex_1()
              .min_w(0)
              .h(17)
              .truncate()
              .text_size(TEXT.body)
              .line_height("17px")
              .text_color(state?.error ? t.danger : t.muted)
              .when(Boolean(state?.error ?? state?.result), (el) => el.tooltip(state.error ?? state.result))
              .child(state?.error ?? state?.result ?? ""),
          )
          .child(this.button(t, "w-hive-import", state?.importing ? "Importing..." : "Import selected", true, (_e, cx) => this.importIfReady(cx), undefined, importable)),
      );
  }

  hiveRow(t, machine, state, g, found) {
    // Look goes to this app's settings.json, so it only applies to the computer the app runs on.
    const here = g.key !== "look" || machine === "local";
    const usable = found && g.available && here;
    const on = usable && state.picked.has(g.key);
    return h_flex()
      .id(`w-hive-${g.key}`)
      .h(28)
      .gap(10)
      .items_center()
      .child(this.checkbox(t, `w-hive-use-${g.key}`, on, usable && !state.importing, (cx) => {
        if (on) state.picked.delete(g.key);
        else state.picked.add(g.key);
        cx.notify();
      }))
      .child(div().flex_none().w(150).text_size(TEXT.field).text_color(usable ? t.foreground : t.muted).opacity(usable ? 1 : 0.6).child(g.title))
      .child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).text_color(t.dim).opacity(usable ? 1 : 0.6).child(here ? g.preview : "Only for this computer"));
  }

  checkbox(t, id, on, enabled, onToggle) {
    return div()
      .id(id)
      .flex_none()
      .w(16)
      .h(16)
      .rounded(RADIUS.sm)
      .border_1()
      .border_color(on ? t.accent : t.ring)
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
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(on ? t.accent : t.ring)
      .flex()
      .items_center()
      .justify_center()
      .opacity(enabled ? 1 : 0.4)
      .tooltip(enabled ? "Default for new sessions" : "Pick this agent first")
      .when(enabled, (el) => el.cursor_pointer().on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click((_e, cx) => onPick(cx)))
      .when(on, (el) => el.child(div().w(8).h(8).rounded(RADIUS.sm).bg(t.accent)));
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
          .child(div().h(20).text_size(TEXT.field).font_semibold().text_color(t.foreground).opacity(r.use ? 1 : 0.6).child(r.name))
          .child(div().min_h(17).text_size(TEXT.body).line_height("17px").text_color(r.error ? t.danger : t.dim).child(detail)),
      )
      .child(
        div()
          .flex_none()
          .when(!levels, (el) => el.tooltip(`No permission levels for ${r.name}`))
          .child(levels ? levelSegment : div().h(30).px(11).flex().items_center().rounded(RADIUS.lg).border_1().border_color(t.border).text_size(TEXT.body).text_color(t.dim).child("No levels")),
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
        .child(div().text_size(TEXT.field).text_color(t.foreground).child(label));
    return v_flex()
      .gap(4)
      .child(
        h_flex()
          .gap(16)
          .items_center()
          .child(div().w(110).flex_none().text_size(TEXT.field).font_semibold().text_color(t.foreground).child(r.name))
          .child(div().w(120).flex_none().child(box("mcp", "wireMcp", "ktrl tools", r.wiring.mcp, `${r.name} takes MCP servers only from its own config`)))
          .child(div().child(box("skills", "wireSkills", "Skills", r.wiring.skills, `${r.name} takes skills only from files in the checkout`))),
      )
      .when(Boolean(r.wireError), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.danger).child(r.wireError)));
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
          .when(rows.length === 0, (el) => el.child(div().h(40).text_size(TEXT.field).text_color(t.muted).child("No agents picked. Go back to pick one, or skip this.")))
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
      .child(div().flex_1().min_w(0).truncate().text_size(TEXT.field).text_color(usable ? t.foreground : t.muted).opacity(usable ? 1 : 0.6).child(f.path))
      .child(div().flex_none().text_size(TEXT.body).text_color(!broken ? t.dim : f.configured ? t.ansi3 : t.muted).opacity(usable ? 1 : 0.6).child(broken ? f.problem : `${f.repos} ${f.repos === 1 ? "repo" : "repos"}`));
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
          .when(waiting, (el) => el.child(div().h(28).text_size(TEXT.field).text_color(t.muted).child("Waiting for the ktrl daemon...")))
          .when(!waiting && !state?.folders, (el) => el.child(div().h(28).text_size(TEXT.field).text_color(t.muted).child("Looking for repo folders...")))
          .when(!waiting && state?.folders && folders.length === 0, (el) => el.child(div().h(28).text_size(TEXT.field).text_color(t.muted).child("No folders with repos found in the usual places. Add one below.")))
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
              .rounded(RADIUS.lg)
              .border_1()
              .border_color(this.repoInputFocused ? t.accent : t.input)
              .bg(t.background)
              .text_size(TEXT.field)
              .text_color(t.foreground),
          )
          .child(this.button(t, "w-repo-add", "Add", false, (_e, cx) => this.addRepoFolder(cx), undefined, typed && !waiting)),
      )
      .child(div().min_h(17).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state?.addError ?? state?.error ?? ""))
      .child(div().min_h(17).text_size(TEXT.body).line_height("17px").text_color(t.dim).opacity(shown.length ? 1 : 0.5).child(shown.length ? `Found: ${shown.join(", ")}${total > shown.length ? `, +${total - shown.length}` : ""}` : "No repos in the ticked folders"));
  }

  pageFeatures(t) {
    const list = features();
    const label = (text) => div().w(84).text_size(TEXT.field).text_color(t.muted).child(text);
    return v_flex()
      .gap(16)
      .child(this.title(t, "What do you want to see?", "Turn off what you won't use. Nothing is deleted, and you can turn it back on any time."))
      .child(
        v_flex()
          .rounded(RADIUS.dialog)
          .border_1()
          .border_color(t.border)
          .bg(t.background)
          .overflow_hidden()
          .children(list.map((f, i) => this.featureRow(t, f, i === list.length - 1))),
      )
      .child(
        h_flex()
          .gap(28)
          .items_center()
          .flex_wrap()
          .child(h_flex().gap(10).items_center().child(label("Appearance")).child(this.segment(t, APPEARANCES, this.appearance, (v, cx) => this.setAppearance(v, cx))))
          .child(h_flex().gap(10).items_center().child(label("Size")).child(this.sizeControl(t))),
      )
      .child(div().text_size(TEXT.body).text_color(t.dim).child("More in Settings > Features and Settings > Look."));
  }

  featureRow(t, f, last) {
    return h_flex()
      .h(52)
      .px(14)
      .gap(12)
      .items_center()
      .when(!last, (el) => el.border_b(1).border_color(t.border))
      .child(
        v_flex()
          .id(`w-feature-about-${f.id}`)
          .flex_1()
          .min_w(0)
          .gap(2)
          .tooltip(f.about)
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(f.title))
          .child(div().truncate().text_size(TEXT.body).text_color(t.muted).child(f.about)),
      )
      .child(this.toggle(t, `w-feature-${f.id}`, f.enabled, () => run("feature.set", { id: f.id, enabled: !f.enabled })));
  }

  // The app's switch (ui::switch), as in Settings > Features.
  toggle(t, id, on, onClick) {
    return Switch.new(id).checked(on).on_change((_next, cx) => onClick(null, cx))
      .flex_none().cursor_pointer().rounded_full().border_1().border_color("#00000000")
      .focus((el) => el.border_color(t.blocked))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .child(SwitchFace.new(`${id}-face`, { on }));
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
      .child(this.userRow(t, machine, waiting))
      .child(
        h_flex()
          .gap(12)
          .items_center()
          .h(56)
          .px(12)
          .rounded(RADIUS.xl)
          .border_1()
          .border_color(t.border)
          .bg(t.raised)
          .child(div().flex_1().min_w(0).text_size(TEXT.field).text_color(this.hiveFound && !waiting ? t.foreground : t.dim).child(this.hiveFound === null || waiting ? "Looking for a Hive setup..." : this.hiveFound ? "Found a Hive setup -- import it first?" : "No Hive setup on this machine"))
          .child(this.button(t, "w-hive-banner", "Import", false, (_e, cx) => this.go(PAGE_HIVE, cx), undefined, Boolean(this.hiveFound))),
      )
      .child(
        v_flex()
          .gap(14)
          .opacity(loading ? 0.5 : 1)
          .when(waiting, (el) =>
            el.child(
              h_flex().h(40).gap(8).items_center()
                .when(daemon?.state !== "failed", (row) => row.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900)))
                .child(div().text_size(TEXT.field).text_color(t.muted).child(daemon?.state === "failed" ? `The ktrl daemon did not start${daemon.error ? `: ${daemon.error}` : "."}` : "Waiting for the ktrl daemon...")),
            ),
          )
          .when(!waiting && !rows, (el) => el.child(div().h(40).text_size(TEXT.field).text_color(t.muted).child("Looking for agents...")))
          .when(!waiting && Boolean(rows) && rows.length === 0, (el) => el.child(div().text_size(TEXT.field).text_color(t.muted).child(`No supported agents found on ${machine === "local" ? "this computer" : machine}.`)))
          .children(waiting ? [] : (rows ?? []).map((r) => this.agentRow(t, machine, state, r))),
      )
      .when(!waiting && Boolean(state?.error), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)))
      .child(div().text_size(TEXT.body).text_color(t.dim).child("The filled circle is the default for new sessions. Only agents found on the machine show."));
  }

  userRow(t, machine, waiting) {
    const state = this.userState[machine];
    const loading = waiting || !state || state.loading || state.applying;
    const hint = `${state?.configured ? "" : "Your login name for now. "}Memories you write carry it; private ones show only to you.`;
    return h_flex()
      .gap(10)
      .items_center()
      .child(div().w(84).flex_none().text_size(TEXT.field).text_color(t.muted).child("Your name"))
      .child(
        Input.new(this.userInput)
          .w(200)
          .flex_none()
          .h(34)
          .px(10)
          .items_center()
          .rounded(RADIUS.lg)
          .border_1()
          .border_color(this.userInputFocused ? t.accent : t.input)
          .bg(t.background)
          .text_size(TEXT.field)
          .text_color(t.foreground)
          .opacity(loading ? 0.5 : 1),
      )
      // Two lines high whatever it says, so an error never moves the rows below.
      .child(
        div().id("w-user-hint").flex_1().min_w(0).h(34).overflow_hidden().flex().items_center().when(Boolean(state?.error), (el) => el.tooltip(state.error))
          .child(div().w_full().text_size(TEXT.body).line_height("17px").text_color(state?.error ? t.danger : t.dim).child(state?.error ?? hint)),
      );
  }

  checkRow(t, machine, c, loading) {
    const colors = { ok: t.ansi2, warn: t.ansi3, fail: t.danger, skip: t.dim };
    return h_flex()
      .id(`w-check-${machine}-${c.key}`)
      .w_1_2()
      .h(26)
      .pr(16)
      .gap(10)
      .items_center()
      .opacity(loading ? 0.5 : 1)
      .child(div().w(7).h(7).flex_none().rounded(RADIUS.sm).bg(colors[c.state] ?? t.dim))
      .child(div().flex_none().w(150).truncate().text_size(TEXT.field).text_color(t.foreground).child(c.title))
      .child(div().id(`w-check-detail-${machine}-${c.key}`).flex_1().min_w(0).truncate().text_size(TEXT.body).text_color(t.muted).when(Boolean(c.detail), (el) => el.tooltip(c.detail)).child(c.detail ?? ""))
      .when(Boolean(c.fix), (el) =>
        el.child(
          div()
            .id(`w-check-fix-${machine}-${c.key}`)
            .flex_none()
            .text_size(TEXT.body)
            .font_medium()
            .text_color(t.accent)
            .opacity(loading ? 0.4 : 1)
            .when(!loading, (b) => b.cursor_pointer().hover((s) => s.underline()))
            .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
            .on_click((_e, cx) => !loading && this.runCheck(machine, cx, () => daemonCall(c.fix.op, c.fix.input)))
            .child(c.fix.label),
        ),
      );
  }

  checkGroup(t, machine) {
    const state = this.checks[machine];
    const loading = !state || state.loading;
    const rows = [...(machine === "local" ? [this.appCheck()] : []), ...(state?.rows ?? [])];
    return v_flex()
      .gap(2)
      .child(
        h_flex()
          .gap(8)
          .items_center()
          .h(22)
          .text_size(TEXT.body)
          .font_semibold()
          .text_color(t.muted)
          .child(machine === "local" ? "This computer" : machine)
          // The spinner's slot is always there, so the heading never moves.
          .child(div().w(12).h(12).flex_none().when(loading, (el) => el.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900)))),
      )
      // Two columns, so a dozen checks and the start hints fit without a scroll.
      .child(h_flex().flex_wrap().children(rows.map((c) => this.checkRow(t, machine, c, loading))))
      .when(!state?.rows, (el) => el.child(h_flex().h(26).text_size(TEXT.body).text_color(t.muted).child("Checking...")))
      .when(Boolean(state?.error), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)));
  }

  // The one check the app makes itself: does it run with the daemon of its own version?
  appCheck() {
    const u = updates();
    const app = u.app?.version;
    const daemon = u.daemon?.version;
    const same = Boolean(app) && app === daemon;
    return { key: "app", title: "Ktrlr app", state: !daemon ? "skip" : same ? "ok" : "warn", detail: !daemon ? "the daemon has not answered yet" : same ? `${app}, the same as the daemon` : `${app}; the daemon runs ${daemon}` };
  }

  pageLast(t) {
    const pal = bound("app.palette");
    const others = daemonMachines().filter((m) => m.link !== "connected").map((m) => m.name);
    return v_flex()
      .gap(14)
      .child(this.title(t, "Ready", "Ktrlr checked that the pieces work together. Close Ktrlr and your agents keep working."))
      .child(v_flex().gap(10).children(this.checkMachines().map((m) => this.checkGroup(t, m))))
      .child(div().h(1).bg(t.border))
      .child(
        h_flex()
          .gap(6)
          .items_center()
          .text_size(TEXT.field)
          .child(div().text_color(t.muted).child(others.length ? `Other machines: ${others.join(", ")}.` : "Your other machines can run sessions too."))
          .child(div().id("w-add-machine").text_color(t.accent).cursor_pointer().hover((s) => s.underline()).on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click(() => run("mod.open", { name: "machine-add" })).child("Add a machine"))
          .child(div().flex_1())
          .child(div().id("w-discord").text_color(t.accent).cursor_pointer().hover((s) => s.underline()).on_click((_e, cx) => cx.open_url(DISCORD)).child("Join the Discord")),
      )
      .child(this.para(t, `${pal ? `${pal} opens every command. ` : ""}Your agent can change this window or add launchers; give it this line:`))
      .child(this.copyLine(t, ASK));
  }

  render() {
    const t = theme();
    const blocked = this.nextBlocked();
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
        if (this.userInputFocused && this.page === 1) return;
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
          .child(image("frame/welcome/ktrlr.png").w(24).h(24).rounded(RADIUS.md).flex_none())
          .child(div().text_size(TEXT.title).font_semibold().text_color(t.foreground).child("Welcome to Ktrlr"))
          .child(div().px(6).py(0.5).rounded(RADIUS.controlSm).border_1().border_color(t.input).text_color(t.muted).text_size(TEXT.caption).font_semibold().child("BETA"))
          .child(div().flex_1())
          .child(div().text_size(TEXT.detail).text_color(t.dim).child("Drag to move"))
          .child(
            div()
              .id("w-close")
              .w(26)
              .h(26)
              .rounded(RADIUS.control)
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
          .child(div().flex_1().min_w(0).px(8).truncate().text_right().text_size(TEXT.body).text_color(t.dim).when(Boolean(blocked), (el) => el.id("w-next-why").tooltip(blocked)).child(blocked ?? ""))
          .when(this.page > 1, (el) => el.child(this.button(t, "w-back", "Back", false, (_e, cx) => this.go(this.page - 1, cx))))
          .child(
            this.page < PAGES
              ? this.button(t, "w-next", "Next", true, (_e, cx) => this.next(cx), "arrow-right", !blocked)
              : this.button(t, "w-start", this.canStartSession() ? "New session" : spaces().length ? "Done" : "Open a terminal", true, () => this.start(), "arrow-right"),
          ),
      );
  }
}
