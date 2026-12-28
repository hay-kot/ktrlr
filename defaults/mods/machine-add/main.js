// Add a machine: the hosts in ~/.ssh/config to pick from (or type one),
// each added with one click (the daemon's `machine.add`, a run whose steps
// show here). When the machine needs something first (herdr-core installed there, a password, a new host
// key), the picker explains what to run in a terminal. Machines that need
// no answers are added quietly. Opened as a dialog
// (`mod.open machine-add`); the sidebars' Add machine and the welcome
// open it.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextView } from "gpui-base";
import { daemonMachines, daemonCall, hc, exec, run, home, readTextFile, theme, props, closeOverlay, shell, tint } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

const I = (name) => `icons/ui/${name}.svg`;
// What a failed add leaves a person to answer in a terminal: core's own words
// (`reason` from the daemon), or the text when only a run's error is left.
const ASK_REASONS = ["hc_missing", "incompatible", "login_needed", "auth_failed", "host_key"];
const ASK_TEXT = /password|passphrase|host key|permission denied|login|herdr-core.*(not installed|missing|not found)/i;
const REASON_OF_LINK = { needs_login: "login_needed", host_key: "host_key" };
const shellArg = (target) => /^[a-z0-9_@%+=:,./-]+$/i.test(target) ? target : "'" + target.replace(/'/g, "'\\''") + "'";

// An Include's files, as ssh finds them: ~ is home, a relative path is
// under ~/.ssh, and a pattern matches files (through sh; none where there's no sh).
async function includeFiles(value) {
  const paths = (value.match(/"[^"]*"|\S+/g) ?? [])
    .map((p) => p.replace(/^"|"$/g, ""))
    .map((p) => (p.startsWith("~/") ? `${home()}/${p.slice(2)}` : p.startsWith("/") || /^[a-z]:[\\/]/i.test(p) ? p : `${home()}/.ssh/${p}`));
  const files = [];
  for (const p of paths) {
    if (!/[*?[]/.test(p)) {
      files.push(p);
      continue;
    }
    // From a Windows program, Git's sh gets the pattern already expanded, one
    // argument per file, unless a space made it quoted: then sh expands it, and
    // takes a backslash as an escape. So read every argument, never split one
    // at its spaces, and give sh slashes.
    const glob = /^[a-z]:/i.test(p) ? p.replace(/\\/g, "/") : p;
    const r = await exec("sh", ["-c", 'IFS=; for p in "$@"; do for f in $p; do [ -f "$f" ] && printf "%s\\n" "$f"; done; done', "sh", glob]).catch(() => null);
    files.push(...(r?.stdout ?? "").split("\n").filter(Boolean));
  }
  return files;
}

// Host entries people can pick: named ones, not patterns, from the file
// and the files it includes (ssh stops 16 deep).
async function parseConfig(text, hosts = [], depth = 0) {
  let cur = null;
  for (const raw of (text ?? "").split("\n")) {
    const m = raw.trim().match(/^([^\s#=]+)\s*=?\s*(.*)$/);
    if (!m) continue;
    const [key, value] = [m[1].toLowerCase(), m[2].trim()];
    if (key === "host" || key === "match") {
      const names = key === "host" ? value.split(/\s+/).filter((h) => h && !/[*?!]/.test(h) && !hosts.some((x) => x.alias === h || x.aliases.includes(h))) : [];
      cur = names.length ? { alias: names[0], aliases: names.slice(1), hostname: null, user: null } : null;
      if (cur) hosts.push(cur);
    } else if (key === "include" && depth < 16) {
      for (const f of await includeFiles(value)) await parseConfig(await readTextFile(f).catch(() => null), hosts, depth + 1);
    } else if (cur && key === "hostname") cur.hostname = value;
    else if (cur && key === "user") cur.user = value;
  }
  return hosts;
}

export default class MachineAdd extends View {
  init(_props, cx) {
    this.hosts = null;
    this.state = {}; // target -> "adding" | error text
    this.pending = new Set();
    this.runs = {}; // target -> { id, step } while its machine.add run goes
    this.runIds = {}; // target -> the id of its last machine.add run
    this.linger = {}; // machine -> core's facts for a machine whose agents stop at logout
    this.refreshing = false;
    this.typed = "";
    this.input = InputState.new({ placeholder: "user@host" });
    this.input.on("change", (_e, cx) => { this.typed = this.input.value(); cx.notify(); });
    this.input.on("submit", (_e, cx) => this.add(this.typed, cx));
    this.inputFocused = true;
    this.input.on("focus", (_e, cx) => { this.inputFocused = true; cx.notify(); });
    this.input.on("blur", (_e, cx) => { this.inputFocused = false; cx.notify(); });
    this.input.focus();
    cx.timer.after(600, () => this.input.focus());
    this.macs = {}; // target -> { name, core } for an added Mac
    this.opened = {};
    this.handle = cx.focus_handle();
    cx.spawn(async (cx) => {
      this.hosts = await parseConfig(await readTextFile(`${home()}/.ssh/config`).catch(() => null));
      await this.refresh();
      cx.notify();
    });
    cx.timer.every(1000, (cx) => {
      if (!Object.keys(this.runs).length) return;
      cx.spawn(async (cx) => {
        await this.followRuns();
        cx.notify();
      });
    });
    cx.timer.every(3000, (cx) => {
      if ((!this.pending.size && !this.added.length) || this.refreshing) return;
      this.refreshing = true;
      cx.spawn(async (cx) => {
        try {
          await this.refresh();
          cx.notify();
        } finally {
          this.refreshing = false;
        }
      });
    });
  }

  // The machines the daemon links to, live.
  get added() {
    return daemonMachines().filter((m) => m.target);
  }

  // Looks for a machine a person finished adding in a terminal, and reads core's logout facts.
  async refresh() {
    if (this.pending.size) await daemonCall("machine.list");
    // `machine.list` has no linger facts, so this one read of core's list stays.
    const r = await hc(["machine", "ls", "--json"]).catch(() => null);
    try {
      if (r?.code === 0) this.linger = Object.fromEntries((JSON.parse(r.stdout).machines ?? []).filter((m) => m.keeps_running_after_logout === false).map((m) => [m.name, m]));
    } catch {}
    for (const target of this.pending) {
      const machine = this.added.find((m) => m.target === target || m.name === target);
      // Core lists a machine whose login or host key still waits for the person: the guidance stays until the link is past that.
      if (!machine || machine.link in REASON_OF_LINK) continue;
      this.pending.delete(target);
      delete this.state[target];
      if (this.typed.trim() === target) {
        this.input.set_value("");
        this.typed = "";
      }
      await this.checkMac(target);
    }
  }

  isAdded(target) {
    return this.added.some((m) => m.target === target || m.name === target);
  }

  add(target, cx) {
    target = target.trim();
    if (!target || this.state[target] === "adding") return;
    this.pending.delete(target);
    this.state[target] = "adding";
    delete this.runs[target];
    delete this.runIds[target];
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("machine.add", { target });
      if (answer.ok) {
        this.runs[target] = { id: answer.result.run_id, step: null };
        this.runIds[target] = answer.result.run_id;
      } else this.failed(target, answer.error);
      cx.notify();
    });
  }

  // The add is a run: show its step while it goes, then settle on its outcome.
  async followRuns() {
    for (const [target, held] of Object.entries(this.runs)) {
      const answer = await daemonCall("run.show", { run: held.id });
      if (!answer.ok) {
        delete this.runs[target];
        this.failed(target, answer.error);
        continue;
      }
      const { run: r, steps } = answer.result;
      held.step = steps.findLast((x) => x.status === "running")?.title ?? held.step;
      if (!["succeeded", "failed", "cancelled"].includes(r.status)) continue;
      delete this.runs[target];
      if (r.status === "succeeded") {
        delete this.state[target];
        if (this.typed.trim() === target) {
          this.input.set_value("");
          this.typed = "";
        }
        await this.refresh();
        await this.checkMac(target);
      } else this.failed(target, { kind: "unavailable", message: r.error || `The add ${r.status}.`, reason: null });
    }
  }

  failed(target, error) {
    const machine = this.added.find((m) => m.target === target || m.name === target);
    const reason = error.reason ?? REASON_OF_LINK[machine?.link] ?? error.kind;
    if (ASK_REASONS.includes(reason) || ASK_TEXT.test(error.message ?? "")) {
      const quoted = shellArg(target);
      this.pending.add(target);
      this.state[target] = `Couldn't add ${target} here: it needs you to answer something (a password, a new host key, or installing herdr-core there). Run \`hc machine add ${quoted}\` in a terminal. \`hc machine --help\` shows the options.`;
    } else this.state[target] = error.message || "it didn't work";
  }

  // macOS asks on its own screen before anything reads Desktop, Documents
  // or Downloads, and the asking program waits: say so once, with the way
  // to allow it for good.
  async checkMac(target) {
    const m = this.added.find((x) => x.target === target || x.name === target);
    if (!m) return;
    const r = await exec("sh", ["-c", 'uname; command -v herdr-core || echo "$HOME/.local/bin/herdr-core"'], { on: m.name }).catch(() => null);
    const [os, core] = (r?.stdout ?? "").trim().split("\n");
    if (os === "Darwin") this.macs[target] = { name: m.name, core: core ?? "~/.local/bin/herdr-core" };
  }

  logoutCard(t, m) {
    const command = `sudo loginctl enable-linger -- ${shellArg(this.linger[m.name]?.logout_linger_user ?? "<user>")}`;
    return v_flex().id(`ma-logout-${m.name}`).mx(10).mb(8).p(12).gap(8).rounded(RADIUS.xl)
      .bg(tint(t.warning, "wash")).border_1().border_color(tint(t.warning, "edge"))
      .child(div().text_size(TEXT.field).font_semibold().text_color(t.foreground).child(`Agents on ${m.name} stop when you disconnect`))
      .child(div().text_size(TEXT.body).line_height("18px").text_color(t.muted)
        .child("The server ends your programs when your last login closes, for example when your laptop sleeps."))
      .child(div().text_size(TEXT.body).text_color(t.muted).child(`Run this on ${m.name} once:`))
      .child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(TEXT.body).text_color(t.foreground).child(command))
        .child(div().id(`ma-logout-copy-${m.name}`).px(10).py(4).rounded(RADIUS.md).bg(t.raised).text_color(t.foreground)
          .text_size(TEXT.body).cursor_pointer().hover(s => s.bg(t.hover))
          .on_click((_e, cx) => { cx.write_to_clipboard(command); this.copiedCommand = command; cx.notify(); })
          .child(this.copiedCommand === command ? "Copied" : "Copy")));
  }

  macCard(t, target) {
    const mac = this.macs[target];
    return v_flex()
      .mx(10)
      .mb(8)
      .p(12)
      .gap(8)
      .rounded(RADIUS.xl)
      .bg(tint(t.blocked, "wash"))
      .border_1()
      .border_color(tint(t.blocked, "edge"))
      .child(div().text_size(TEXT.field).font_semibold().text_color(t.foreground).child(`${mac.name} is a Mac: allow its folders once`))
      .child(
        div()
          .text_size(TEXT.body)
          .line_height("18px")
          .text_color(t.muted)
          .child("macOS asks on the Mac's own screen before an agent reads Desktop, Documents or Downloads, and waits until someone answers. Give herdr-core Full Disk Access there and it never asks again: in the list, press + and pick this file:"),
      )
      .child(div().px(8).py(4).rounded(RADIUS.md).bg(t.background).border_1().border_color(t.border).text_size(TEXT.body).text_color(t.foreground).child(mac.core))
      .child(
        h_flex()
          .gap(8)
          .items_center()
          .child(
            div()
              .id(`ma-mac-${target}`)
              .h(28)
              .px(12)
              .flex()
              .items_center()
              .rounded(RADIUS.control)
              .bg(t.primary)
              .text_color(t.primary_foreground)
              .text_size(TEXT.body)
              .font_medium()
              .cursor_pointer()
              .hover((s) => s.opacity(0.88))
              .on_click((_e, cx) => {
                exec("open", ["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"], { on: mac.name }).catch(() => null);
                this.opened[target] = true;
                cx.notify();
              })
              .child(`Open the setting on ${mac.name}`),
          )
          .when(Boolean(this.opened[target]), (el) => el.child(div().text_size(TEXT.body).text_color(t.dim).child("It's open on the Mac's screen."))),
      );
  }

  close() {
    closeOverlay(props().overlay);
  }

  key(e, cx) {
    if (e.key === "escape") { this.close(); cx.stop_propagation(); }
  }

  logButton(t, target) {
    return div().id(`ma-log-${target}`).px(8).py(3).rounded(RADIUS.md).bg(t.raised).text_color(t.foreground)
      .text_size(TEXT.body).cursor_pointer().hover(s => s.bg(t.hover))
      .on_click(() => run("run.open", { id: this.runIds[target] })).child("Log");
  }

  message(t, target) {
    const text = String(this.state[target]).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    const command = `hc machine add ${shellArg(target)}`;
    // A step the person must take in a terminal is in the needs-you colour; anything else failed and is red.
    const ink = this.pending.has(target) ? t.blocked : t.danger;
    return v_flex().gap(5)
      .child(div().text_size(TEXT.body).text_color(ink).child(TextView.html(`ma-message-${target}`, `<span>${text}</span>`).selectable(true)))
      .when(this.pending.has(target), (el) => el.child(h_flex().child(div()
        .id(`ma-copy-${target}`).px(10).py(4).rounded(RADIUS.md).bg(t.raised).text_color(t.foreground)
        .text_size(TEXT.body).cursor_pointer().hover(s => s.bg(t.hover))
        .on_click((_e, cx) => { cx.write_to_clipboard(command); this.copiedCommand = command; cx.notify(); })
        .child(this.copiedCommand === command ? "Copied" : "Copy"))))
      .when(Boolean(this.runIds[target]) && !this.pending.has(target), (el) => el.child(h_flex().child(this.logButton(t, target))));
  }

  row(t, target, label, sub) {
    const st = this.state[target];
    const done = this.isAdded(target);
    const machine = this.added.find(m => m.target === target || m.name === target);
    const right = done
      ? h_flex().gap(5).items_center().text_size(TEXT.body).text_color(t.ansi2).child(svg(I("circle-check")).size(13)).child("Added")
      : st === "adding"
        ? h_flex().gap(6).items_center().text_size(TEXT.body).text_color(t.muted).child(svg(I("spinner")).size(12).text_color(t.working).spin(shell().motion.spin)).child(this.runs[target]?.step ?? "Connecting")
          .when(Boolean(this.runIds[target]), (el) => el.child(this.logButton(t, target)))
        : div()
              .id(`ma-add-${target}`)
              .px(10)
              .h(26)
              .flex()
              .items_center()
              .rounded(RADIUS.control)
              .border_1()
              .border_color(t.field_border)
              .bg(t.raised)
              .text_size(TEXT.body)
              .font_medium()
              .cursor_pointer()
              .hover((s) => s.bg(t.hover))
              .on_click((_e, cx) => this.add(target, cx))
              .child("Add");
    const idle = !done && !st;
    return v_flex()
      .flex_none()
      .child(
        h_flex()
          .id(`ma-row-${target}`)
          .h(40)
          .px(10)
          .gap(10)
          .items_center()
          .rounded(RADIUS.lg)
          .hover((s) => s.bg(t.hover))
          .when(idle, (el) => el.cursor_pointer().on_click((_e, cx) => this.add(target, cx)))
          .child(svg(I("server")).size(15).text_color(t.muted))
          .child(div().flex_none().text_size(TEXT.field).text_color(t.foreground).child(label))
          .child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).text_color(t.dim).child(sub ?? ""))
          .child(right),
      )
      .when(typeof st === "string" && st !== "adding", (el) => el.child(div().px(35).pb(6).child(this.message(t, target))))
      .when(Boolean(this.macs[target]), (el) => el.child(this.macCard(t, target)))
      .when(machine && this.linger[machine.name] !== undefined, el => el.child(this.logoutCard(t, machine)));
  }

  render() {
    const t = theme();
    const hosts = this.hosts ?? [];
    return v_flex()
      .id("machine-add")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full()
      .min_h(0)
      .p(18)
      .bg(t.popover)
      .text_color(t.foreground)
      .child(h_flex().items_center().child(div().flex_1().text_size(TEXT.title).font_semibold().child("Add a machine")).child(div().id("ma-esc").px(6).py(2).rounded(RADIUS.controlSm).text_size(TEXT.caption).text_color(t.dim).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .child(
        div()
          .pt(6)
          .text_size(TEXT.field)
          .line_height("19px")
          .text_color(t.muted)
          .child("A VPS, a Mac mini, a box at home: Ktrlr reaches it over ssh, and agents there keep running while your laptop sleeps."),
      )
      .child(div().pt(16).pb(6).text_size(TEXT.detail).font_medium().text_color(t.dim).child(hosts.length ? "From your ssh config" : "Your ssh config lists no hosts"))
      .child(
        v_flex()
          .id("ma-hosts")
          .max_h(280)
          .min_h(0)
          .flex_shrink(1)
          .overflow_y_scroll()
          .children(
            this.hosts === null
              ? [div().px(10).py(8).text_size(TEXT.body).text_color(t.dim).child("Reading ~/.ssh/config…")]
              : hosts.filter(h => !this.isAdded(h.alias)).map((h) => this.row(t, h.alias, h.alias, [h.user, h.hostname].filter(Boolean).join("@") || (h.aliases.length ? `also ${h.aliases.join(", ")}` : ""))),
          ),
      )
      .when(this.added.length > 0, el => el.child(v_flex().id("ma-added").max_h(280).min_h(0).overflow_y_scroll()
        .children(this.added.map(m => this.row(t, m.target, m.name, m.target)))))
      .child(div().pt(14).pb(6).text_size(TEXT.detail).font_medium().text_color(t.dim).child("Or type how ssh reaches it"))
      .child(
        h_flex()
          .gap(8)
          .child(
            Input.new(this.input)
              .flex_1()
              .h(34)
              .px(10)
              .gap(6)
              .items_center()
              .rounded(RADIUS.lg)
              .border_1()
              .border_color(this.inputFocused ? t.focus : t.field_border)
              .bg(t.background)
              .text_size(TEXT.field)
              .text_color(t.foreground),
          )
          .child(
            div()
              .id("ma-add-typed")
              .h(34)
              .px(14)
              .flex()
              .items_center()
              .rounded(RADIUS.lg)
              .border_1()
              .border_color(this.typed.trim() ? t.primary : t.border)
              .bg(this.typed.trim() ? t.primary : t.raised)
              .text_color(this.typed.trim() ? t.primary_foreground : t.dim)
              .text_size(TEXT.body)
              .font_medium()
              .cursor_pointer()
              .on_click((_e, cx) => this.add(this.typed, cx))
              .child("Add"),
          ),
      )
      .when(Boolean(this.typed.trim() && this.state[this.typed.trim()]), (el) => el.child(div().pt(6).child(this.message(t, this.typed.trim()))));
  }
}
