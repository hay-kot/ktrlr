// Update your machines: the app opens this dialog when `machine.list` marks a
// machine outdated (its ktrl is missing, incompatible or another version than
// this daemon's), on the first start after an update and when such a machine
// connects. Each Update is the daemon's `machine.update`, a run whose step
// shows on its row. Later closes it until a machine it has not asked about
// turns up or the app starts again; Don't ask again writes settings.json
// `machine_update_prompt: false`. It closes itself once every machine is current.

import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { daemonMachines, daemonCall, updates, appHome, readTextFile, writeTextFile, notify, theme, props, closeOverlay, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

const LINK_LABELS = { connected: "connected", incompatible: "needs an update", not_installed: "ktrl not installed" };
const ENDED = ["succeeded", "failed", "cancelled"];

export default class MachineUpdate extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
    // Rows stay once shown, so an update that finishes doesn't move the others.
    this.names = daemonMachines().filter((m) => m.outdated).map((m) => m.name);
    this.runs = {};
    this.results = {};
    this.closing = false;
    cx.timer.every(1000, (cx) => {
      for (const m of daemonMachines()) if (m.outdated && !this.names.includes(m.name)) this.names.push(m.name);
      if (Object.keys(this.runs).length) cx.spawn(async (cx) => {
        await this.follow();
        cx.notify();
      });
      this.closeWhenCurrent();
      cx.notify();
    });
  }

  machine(name) {
    return daemonMachines().find((m) => m.name === name);
  }

  close() {
    this.closing = true;
    closeOverlay(props().overlay);
  }

  closeWhenCurrent() {
    if (this.closing || Object.keys(this.runs).length) return;
    if (this.names.length && this.names.every((n) => !this.machine(n)?.outdated)) this.close();
  }

  update(name, cx) {
    if (this.runs[name] || !this.machine(name)?.outdated) return;
    this.runs[name] = { id: null, step: "Starting" };
    delete this.results[name];
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("machine.update", { machine: name });
      if (answer.ok) this.runs[name].id = answer.result.run_id;
      else {
        delete this.runs[name];
        this.results[name] = { ok: false, message: answer.error.message || "The update didn't start." };
      }
      cx.notify();
    });
  }

  updateAll(cx) {
    for (const name of this.names) this.update(name, cx);
  }

  // An update is a run: show its step until it ends, then its outcome.
  async follow() {
    for (const [name, held] of Object.entries(this.runs)) {
      if (!held.id) continue;
      const answer = await daemonCall("run.show", { run: held.id });
      if (!answer.ok) {
        delete this.runs[name];
        this.results[name] = { ok: false, message: answer.error.message };
        continue;
      }
      const { run: r, steps } = answer.result;
      held.step = steps.findLast((x) => x.status === "running")?.title ?? held.step;
      if (!ENDED.includes(r.status)) continue;
      delete this.runs[name];
      this.results[name] = r.status === "succeeded" ? { ok: true, message: "Updated; its terminals kept running." } : { ok: false, message: r.error || `The update ${r.status}.` };
    }
  }

  // settings.json `machine_update_prompt: false`, written as Settings writes it.
  dontAsk(cx) {
    cx.spawn(async () => {
      const file = `${appHome()}/settings.json`;
      try {
        const raw = await readTextFile(file);
        const person = raw ? JSON.parse(raw) : {};
        person.machine_update_prompt = false;
        await writeTextFile(file, JSON.stringify(person, null, 2) + "\n", raw);
        this.close();
      } catch (e) {
        notify({ title: "Couldn't save that", body: String(e?.message ?? e), level: "needs" });
      }
    });
  }

  button(t, id, label, primary, enabled, onClick) {
    const filled = primary && enabled;
    const b = h_flex().id(id).h(32).px(14).flex_none().items_center().rounded(RADIUS.lg).border_1()
      .border_color(filled ? t.primary : primary ? t.border : t.field_border).bg(filled ? t.primary : t.raised)
      .text_color(filled ? t.primary_foreground : primary ? t.dim : t.foreground).child(label);
    return enabled ? b.cursor_pointer().hover((s) => s.opacity(0.88)).on_click(onClick) : b.when(!primary, (el) => el.opacity(0.4));
  }

  row(t, name, hub, cx) {
    const m = this.machine(name);
    const run = this.runs[name];
    const result = this.results[name];
    const current = m && !m.outdated;
    const from = m?.link === "not_installed" ? "not installed" : m?.version ? `ktrl ${m.version}` : "unknown version";
    const facts = [current ? `ktrl ${m.version ?? hub}` : `${from} → ${hub}`, m ? (LINK_LABELS[m.link] ?? m.link) : "removed"].join(" · ");
    const note = run ? run.step : result ? result.message : current ? "Up to date." : m?.link === "offline" ? "Offline: it updates when it reconnects and you answer again." : "";
    const color = run ? t.working : result ? (result.ok ? t.ansi2 : t.danger) : t.dim;
    return v_flex().id(`mu-row-${name}`).w_full().min_h(52).px(16).py(10).gap(4).border_b_1().border_color(t.border)
      .child(h_flex().items_center().gap(10)
        .child(v_flex().flex_1().min_w(0).gap(3)
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(name))
          .child(div().text_size(TEXT.caption).text_color(t.dim).child(facts)))
        .child(this.button(t, `mu-update-${name}`, "Update", false, Boolean(m?.outdated) && !run, (_e, cx) => this.update(name, cx))))
      .child(div().id(`mu-note-${name}`).min_h(14).text_size(TEXT.caption).text_color(color).child(note));
  }

  render(cx) {
    const t = theme();
    const hub = updates()?.daemon?.version ?? "this version";
    const pending = this.names.filter((n) => this.machine(n)?.outdated && !this.runs[n]);
    return v_flex()
      .id("machine-update")
      .track_focus(this.handle)
      .on_key_down((e, cx) => {
        if (e.key === "enter") this.updateAll(cx);
        else if (e.key === "escape") this.close();
        else return;
        cx.stop_propagation();
      })
      .size_full().min_h(0).p(18).gap(12).rounded(RADIUS.lg).bg(t.popover).text_size(TEXT.field)
      .child(h_flex().items_center()
        .child(div().flex_1().text_size(TEXT.title).font_semibold().text_color(t.foreground).child("Update your machines"))
        .child(div().text_size(TEXT.caption).text_color(t.dim).child("Esc")))
      .child(div().text_color(t.muted).child(`These machines run another ktrl than this one (${hub}). Updating replaces their daemon; their terminals keep running.`))
      .child(v_flex().id("mu-rows").flex_1().min_h(0).overflow_y_scroll().border_t_1().border_color(t.border)
        .children(this.names.map((name) => this.row(t, name, hub, cx))))
      .child(h_flex().items_center().gap(8).text_size(TEXT.body)
        .child(div().id("mu-dont-ask").flex_1().text_color(t.dim).cursor_pointer().hover((s) => s.text_color(t.foreground)).on_click((_e, cx) => this.dontAsk(cx)).child("Don't ask again"))
        .child(this.button(t, "mu-later", "Later", false, true, () => this.close()))
        .child(this.button(t, "mu-update-all", "Update all", true, pending.length > 0, (_e, cx) => this.updateAll(cx))));
  }
}
