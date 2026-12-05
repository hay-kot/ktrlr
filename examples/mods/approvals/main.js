// Approvals: the orchestrator's pending questions, answered from ktrlr. One
// mod, two copies: in the page bar's status slot it is a pill with the count
// that polls orc and toasts each new request once; opened (a click on the
// pill, or the palette) it is the list where you approve, deny, pick an answer
// or reply with a note. orc owns every approval; this only runs its CLI.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextView } from "gpui-base";
import { exec, readTextFile, modDir, home, notify, openPath, props, run, shared, setShared, theme, Badge, Chip, SectionLabel } from "ktrlr";
import {
  POLL_MS, CACHE_KEY, SEEN_KEY, RECENT_KEY, SHARED_KEY, orcProgram, client, announce, toastFor,
  readJson, writeJson, ago, linkAction, Answer,
} from "./data.js";

const NAME = "approvals";
const I = (name) => `mods/${NAME}/${name}.svg`;

async function orcClient() {
  const config = await readTextFile(`${modDir()}/config.json`).catch(() => null);
  return client(exec, orcProgram(config));
}

export default class Approvals extends View {
  init(_props, cx) {
    this.inSlot = props()?.slot === "status";
    this.orc = null;
    this.error = null;
    this.loading = false;
    this.pending = readJson(localStorage, CACHE_KEY);
    if (this.inSlot) {
      cx.timer.every(POLL_MS, (cx) => this.refresh(cx));
    } else {
      this.recent = readJson(localStorage, RECENT_KEY) ?? [];
      this.answers = new Map();
      this.fields = new Map();
      this.deciding = new Set();
      this.rowErrors = new Map();
      this.current = null;
      this.typing = false;
      this.handle = cx.focus_handle();
      this.handle.focus();
      this.prepare();
    }
    this.refresh(cx);
  }

  refresh(cx) {
    if (this.loading) return;
    this.loading = true;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        this.orc ??= await orcClient();
        if (this.inSlot) await this.poll();
        else await this.load();
        this.error = null;
      } catch (e) {
        this.error = e.message;
      }
      this.loading = false;
      cx.notify();
    });
  }

  async poll() {
    const pending = await this.orc.pending();
    const { fresh, seen } = announce(pending, localStorage.getItem(SEEN_KEY));
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
    const toast = toastFor(fresh);
    if (toast) notify({ ...toast, action: { name: "mod.open", args: { name: NAME } } });
    this.pending = pending;
    writeJson(localStorage, CACHE_KEY, pending);
    this.publish();
  }

  // The pill counts what this says, so an answer in the list shows on it at
  // once instead of at the pill's next poll.
  publish() {
    const pending = this.inSlot ? this.pending ?? [] : this.shown();
    setShared(SHARED_KEY, { count: pending.length, ids: pending.map((a) => a.id) });
  }

  async load() {
    const [pending, recent] = await Promise.all([this.orc.pending(), this.orc.recent()]);
    this.pending = pending.filter((a) => !this.deciding.has(a.id));
    this.recent = recent;
    this.prepare();
    writeJson(localStorage, CACHE_KEY, this.pending);
    writeJson(localStorage, RECENT_KEY, recent);
    this.publish();
  }

  render(_cx) {
    const t = theme();
    return this.inSlot ? this.pill(t) : this.list(t);
  }

  // ---- the pill ------------------------------------------------------------

  pill(t) {
    const n = shared(SHARED_KEY)?.count ?? this.pending?.length ?? 0;
    const tone = this.error ? "error" : n > 0 ? "attention" : "idle";
    const color = tone === "error" ? t.ansi1 : t.muted;
    const tip = this.error
      ? `Approvals: ${this.error}`
      : this.pending == null && n === 0 ? "Loading approvals" : n ? `${n} approval${n > 1 ? "s" : ""} waiting` : "No approvals waiting";
    // Always the same width, never removed: with nothing waiting it fades. The
    // page bar's buttons' size and radius, inset in its slot (mod.json slot_size)
    // so the hover fill never meets the bar's edge.
    return h_flex().id("approvals-slot").size_full().items_center().justify_center()
      .child(h_flex().id("approvals-pill").h(28).w(48).gap(5).items_center().justify_center().rounded(8)
        .cursor_pointer().hover((s) => s.bg(t.hover)).tooltip(tip)
        .opacity(tone === "idle" ? 0.5 : 1)
        .on_click(() => run("mod.open", { name: NAME }))
        .child(svg(I(this.error ? "alert" : "shield")).size(15).flex_none().text_color(color))
        .child(div().opacity(n > 0 && !this.error ? 1 : 0).child(Badge.new("approvals-count", { count: n }))));
  }

  // ---- the list ------------------------------------------------------------

  // Text fields can't be made while rendering: each row gets its own as its data arrives.
  prepare() {
    for (const a of this.pending ?? []) this.answer(a);
  }

  answer(a) {
    let answer = this.answers.get(a.id);
    if (!answer) {
      answer = new Answer(a);
      this.answers.set(a.id, answer);
      const note = InputState.new({ placeholder: `Note: context for your answer, or a reply · ⌘↵ ${answer.choice ? "submit" : "approve"}` });
      const other = InputState.new({ placeholder: "Your answer" });
      note.on("change", (_e, cx) => { answer.note = note.value(); this.rowErrors.delete(a.id); cx.notify(); });
      other.on("change", (_e, cx) => { answer.other = other.value(); this.rowErrors.delete(a.id); cx.notify(); });
      for (const input of [note, other]) {
        input.on("focus", (_e, cx) => { this.typing = true; this.current = a.id; cx.notify(); });
        input.on("blur", (_e, cx) => { this.typing = false; cx.notify(); });
      }
      this.fields.set(a.id, { note, other });
    }
    return answer;
  }

  key(e, cx) {
    const shown = this.shown();
    const a = shown.find((x) => x.id === this.current) ?? shown[0];
    if (!a) return;
    const answer = this.answer(a);
    const m = e.modifiers ?? {};
    if (e.key === "enter" && (m.platform || m.control)) {
      const step = answer.submit(m.shift);
      if (step.error) this.rowErrors.set(a.id, step.error);
      else this.decide(a, step.decision, cx, { keyboard: true });
      cx.stop_propagation();
      cx.notify();
      return;
    }
    if (!this.typing && answer.choice && /^[1-9]$/.test(e.key) && !m.platform && !m.control && !m.alt) {
      this.current = a.id;
      this.pick(a, Number(e.key), cx);
      cx.stop_propagation();
    }
  }

  pick(a, n, cx) {
    const answer = this.answer(a);
    answer.toggle(n);
    if (answer.otherPicked && (n === "other" || n === answer.otherKey)) this.fields.get(a.id).other.focus();
    this.rowErrors.delete(a.id);
    cx.notify();
  }

  shown() {
    return (this.pending ?? []).filter((a) => !this.deciding.has(a.id));
  }

  // Optimistic: the row leaves at once while orc records the answer. If orc
  // refuses (answered elsewhere, or an error) it comes back with orc's words.
  decide(a, decision, cx, { keyboard = false } = {}) {
    const answer = this.answer(a);
    if (decision === "reply" && !answer.canReply) return;
    if (decision === "answer" && !answer.answered) return;
    if (this.deciding.has(a.id)) return;
    const args = answer.args(decision);
    const shown = this.shown();
    const next = shown[shown.findIndex((x) => x.id === a.id) + 1];
    this.deciding.add(a.id);
    this.rowErrors.delete(a.id);
    this.publish();
    if (keyboard && next) {
      this.current = next.id;
      this.fields.get(next.id)?.note.focus();
    }
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const saved = await this.orc.decide(a.id, decision, args);
        this.pending = (this.pending ?? []).filter((x) => x.id !== a.id);
        this.recent = [saved, ...this.recent.filter((r) => r.id !== a.id)].slice(0, 8);
        writeJson(localStorage, RECENT_KEY, this.recent);
      } catch (e) {
        this.rowErrors.set(a.id, e.message);
        notify({ title: "Couldn't record the answer", body: e.message, level: "error" });
      }
      this.deciding.delete(a.id);
      this.publish();
      cx.notify();
    });
  }

  openLink(link, cx) {
    const step = linkAction(link, home());
    try {
      if (step.open === "url") cx.open_url(step.target);
      else if (step.open === "path") openPath(step.target);
      else {
        cx.write_to_clipboard(step.target);
        notify({ title: "Copied", body: step.target, level: "info", timeout: 2000 });
      }
    } catch (e) {
      notify({ title: "Couldn't open the link", body: e.message, level: "error" });
    }
  }

  list(t) {
    const shown = this.shown().filter((a) => this.answers.has(a.id));
    const header = h_flex().h(40).px(14).gap(8).items_center().flex_none().border_b_1().border_color(t.border)
      .child(svg(I("shield")).size(15).flex_none().text_color(shown.length ? t.blocked : t.muted))
      .child(div().text_size(13).font_semibold().child("Approvals"))
      .child(div().text_size(11.5).text_color(t.dim).child(shown.length ? String(shown.length) : ""))
      .child(div().flex_1())
      .child(h_flex().id("ap-refresh").size(26).items_center().justify_center().rounded(6).cursor_pointer()
        .hover((s) => s.bg(t.hover)).tooltip("Refresh").opacity(this.loading ? 0.4 : 1)
        .on_click((_e, cx) => this.refresh(cx))
        .child(svg(I("refresh")).size(13).text_color(t.muted)));
    const banner = div().px(14).py(8).text_size(12).text_color(t.ansi1).child(this.error ?? "");
    const empty = div().px(14).py(24).text_size(12.5).text_color(t.dim)
      .child(this.pending == null ? "Loading approvals" : "Nothing waiting. New requests toast as they arrive.");
    return v_flex().id("approvals").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .size_full().bg(t.popover).text_color(t.foreground)
      .child(header)
      .when(Boolean(this.error), (el) => el.child(banner))
      .child(v_flex().id("ap-list").flex_1().min_h(0).overflow_y_scrollbar()
        .children(shown.map((a) => this.row(a, t)))
        .when(shown.length === 0, (el) => el.child(empty))
        .when(this.recent.length > 0, (el) => el.child(this.recentList(t))));
  }

  row(a, t) {
    const answer = this.answer(a);
    const { note, other } = this.fields.get(a.id);
    const err = this.rowErrors.get(a.id);
    const kind = answer.choice ? (a.multi ? "multi choice" : "choice") : "approval";
    const sep = () => div().text_color(t.dim).child("·");
    const meta = h_flex().flex_wrap().gap(6).items_center().text_size(11).text_color(t.muted)
      .child(Chip.new(`ap-lane-${a.id}`, { label: a.lane }))
      .when(Boolean(a.session_name), (el) => el.child(div().child(a.session_name)))
      .child(sep()).child(div().child(kind)).child(sep()).child(div().child(`#${a.id}`));
    const button = (id, label, icon, { primary = false, enabled = true, tip } = {}, onClick) =>
      h_flex().id(`${id}-${a.id}`).h(28).px(10).gap(5).items_center().rounded(7).flex_none()
        .bg(primary ? t.primary : t.secondary)
        .text_color(primary ? t.primary_foreground : t.secondary_foreground).text_size(12).font_medium()
        .opacity(enabled ? 1 : 0.4)
        .when(enabled, (el) => el.cursor_pointer().hover((s) => s.opacity(0.88)).on_click((_e, cx) => onClick(cx)))
        .when(Boolean(tip), (el) => el.tooltip(tip))
        .child(svg(I(icon)).size(13).flex_none().text_color(primary ? t.primary_foreground : t.muted))
        .child(label);
    const actions = h_flex().gap(6).items_center().pt(8)
      .child(Input.new(note).flex_1().h(28).px(8).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(12))
      // Reply keeps its place: it fades until a note with nothing picked makes it real.
      .child(button("ap-reply", "Reply", "reply", { enabled: answer.canReply, tip: "Send the note back without answering; the orchestrator asks again if it still needs an answer" }, (cx) => this.decide(a, "reply", cx)))
      .child(answer.choice
        ? button("ap-deny", "Dismiss", "x", { tip: "Answer none of these" }, (cx) => this.decide(a, "deny", cx))
        : button("ap-deny", "Deny", "x", {}, (cx) => this.decide(a, "deny", cx)))
      .child(answer.choice
        ? button("ap-yes", "Submit", "check", { primary: true, enabled: answer.answered }, (cx) => this.decide(a, "answer", cx))
        : button("ap-yes", "Approve", "check", { primary: true }, (cx) => this.decide(a, "approve", cx)));
    // Quiet selection: the row the keys act on gets a left bar, always there, faded in.
    const body = v_flex().flex_1().min_w(0).px(14).py(12).gap(6)
      .child(h_flex().gap(8).items_start()
        .child(div().flex_1().min_w(0).text_size(13).font_medium().child(a.title))
        .child(div().flex_none().text_size(11).text_color(t.dim).tooltip(`#${a.id} · ${a.created_at}`).child(ago(a.created_at))))
      .child(meta)
      .when(Boolean(a.detail), (el) => el.child(div().min_w(0).text_size(12.5).text_color(t.foreground).child(TextView.markdown(`ap-detail-${a.id}`, a.detail).selectable(true))))
      .when((a.links ?? []).length > 0, (el) => el.child(h_flex().flex_wrap().gap(6).children(a.links.map((l, i) =>
        h_flex().id(`ap-link-${a.id}-${i}`).h(22).px(7).gap(4).items_center().rounded(5).bg(t.raised).text_size(11).cursor_pointer()
          .hover((s) => s.bg(t.hover)).tooltip(l).on_click((_e, cx) => this.openLink(l, cx))
          .child(svg(I("link")).size(11).flex_none().text_color(t.muted)).child(div().max_w(380).truncate().child(l))))))
      .when(answer.choice, (el) => el.child(this.choices(a, answer, other, t)))
      .child(actions)
      .when(Boolean(err), (el) => el.child(div().text_size(11.5).text_color(t.ansi1).child(err)));
    const current = this.current === a.id || (this.current == null && this.shown()[0]?.id === a.id);
    return h_flex().id(`ap-row-${a.id}`).items_stretch().border_b_1().border_color(t.border)
      .on_mouse_down("left", (_e, cx) => { this.current = a.id; cx.notify(); })
      .child(div().w(2).flex_none().bg(t.focus).opacity(current ? 1 : 0))
      .child(body);
  }

  choices(a, answer, other, t) {
    const option = (key, label, detail, on, recommended) =>
      h_flex().id(`ap-opt-${a.id}-${key}`).gap(8).px(8).py(6).items_start().rounded(7).cursor_pointer()
        .border_1().border_color(on ? t.focus : t.border).bg(on ? t.selected : t.background)
        .hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => { this.current = a.id; this.pick(a, key, cx); })
        .child(div().size(14).mt(1).flex_none().rounded(a.multi ? 3 : 7).border_1().border_color(on ? t.accent : t.input)
          .bg(on ? t.accent : t.background).child(svg(I("check")).size(12).text_color(t.accent_foreground).opacity(on ? 1 : 0)))
        // min_w(0) all the way down: a flex child is as wide as its text by default, so a long
        // option widened the row instead of wrapping (hc-sp28wan4).
        .child(v_flex().flex_1().min_w(0).gap(2)
          .child(h_flex().flex_wrap().items_center().gap_x(6).gap_y(3)
            .child(div().min_w(0).text_size(12.5).child(label))
            .when(recommended, (el) => el.child(Chip.new(`ap-rec-${a.id}-${key}`, { label: "Recommended", tone: "success" }))))
          .when(Boolean(detail), (el) => el.child(div().min_w(0).text_size(11.5).text_color(t.muted).child(detail))))
        .child(div().flex_none().text_size(11).text_color(t.dim).child(typeof key === "number" && key <= 9 ? String(key) : ""));
    const options = (a.options ?? []).map((o, i) => option(i + 1, o.label, o.detail, answer.picks.has(i + 1), Boolean(o.recommended)));
    if (a.allow_other) options.push(option(answer.otherKey, "Write my own answer", "", answer.otherPicked, false));
    return v_flex().gap(5).pt(4)
      .child(SectionLabel.new(`ap-pick-${a.id}`, { text: `${a.multi ? "Pick any" : "Pick one"}${a.allow_other ? " or write your own" : ""}` }))
      .children(options)
      .when(answer.otherPicked, (el) => el.child(Input.new(other).h(28).px(8).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(12)));
  }

  recentList(t) {
    const word = (a) => (a.status === "denied" && a.kind === "choice" ? "dismissed" : a.status);
    const picked = (a) => [...(a.answer?.choices ?? []), ...(a.answer?.other ? [`"${a.answer.other}"`] : [])].join(", ");
    const dot = { approved: t.working, answered: t.working, denied: t.ansi1, replied: t.accent };
    return v_flex().pt(6).pb(10)
      .child(h_flex().px(14).py(6).gap(6).text_size(11).text_color(t.dim).child(div().child("Recent")).child(div().flex_1()).child(String(this.recent.length)))
      .children(this.recent.map((a) => h_flex().id(`ap-past-${a.id}`).px(14).py(4).gap(8).items_center().text_size(12)
        .tooltip(a.note ? `${a.title}\n-- ${a.note}` : a.title)
        .child(div().size(7).flex_none().rounded(4).bg(dot[a.status] ?? t.muted))
        .child(div().flex_1().truncate().child(a.status === "answered" ? `${a.title} → ${picked(a)}` : a.title))
        .child(div().flex_none().text_size(11).text_color(t.dim).child(`${word(a)} · ${ago(a.decided_at || a.created_at)}`))));
  }
}
