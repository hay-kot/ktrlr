// The orchestrator's approvals, through its CLI. Nothing here knows ktrlr:
// `exec` is passed in, so the pill, the list and the tests share one copy.
// orc owns every approval; the mod only keeps what it needs to paint fast.

export const POLL_MS = 20000;
export const CACHE_KEY = "approvals-cache";
export const SEEN_KEY = "approvals-seen";
export const RECENT_KEY = "approvals-recent";
export const SHARED_KEY = "approvals.pending";

/** The orc to run: `orc` in the mod's config.json, else `orc` on the shell's PATH. */
export function orcProgram(configText) {
  try {
    const orc = JSON.parse(configText ?? "null")?.orc;
    if (typeof orc === "string" && orc.trim()) return orc.trim();
  } catch {}
  return "orc";
}

export function client(exec, program) {
  async function orc(args) {
    let r;
    try {
      r = await exec(program, args, { timeout: 30000 });
    } catch (e) {
      throw new Error(program === "orc" ? `${e.message}. Put orc on PATH, or set "orc" in the mod's config.json.` : e.message);
    }
    if (r.code !== 0) throw new Error((r.stderr || r.stdout || `exit ${r.code}`).trim().replace(/^error: /, ""));
    return JSON.parse(r.stdout);
  }
  return {
    async pending() {
      return (await orc(["approval", "ls", "--all", "--status", "pending", "--json"])).approvals ?? [];
    },
    async recent(limit = 8) {
      return (await orc(["approval", "ls", "--all", "--status", "decided", "--limit", String(limit), "--json"])).approvals ?? [];
    },
    decide(id, decision, { note = "", picks = [], other = "" } = {}) {
      return orc(decideArgs(id, decision, { note, picks, other }));
    },
  };
}

export function decideArgs(id, decision, { note = "", picks = [], other = "" } = {}) {
  const args = ["approval", "decide", String(id), decision, "--note", note, "--other", other];
  for (const p of picks.filter((p) => Number.isInteger(p) && p >= 1 && p <= 9)) args.push("--pick", String(p));
  return [...args, "--json"];
}

/**
 * Which pending approvals to announce, and the ids to remember. The first poll
 * on a new install remembers what is already there without a toast, so a fresh
 * install does not announce history; after that each id toasts once, across
 * restarts and page switches (the pill starts again on each).
 */
export function announce(pending, seenText) {
  const ids = pending.map((a) => a.id);
  if (seenText == null) return { fresh: [], seen: ids };
  let seen;
  try {
    seen = new Set(JSON.parse(seenText));
  } catch {
    seen = new Set();
  }
  return { fresh: pending.filter((a) => !seen.has(a.id)), seen: ids };
}

/** The toast for newly pending approvals, or null. */
export function toastFor(fresh) {
  if (fresh.length === 0) return null;
  if (fresh.length === 1) {
    const a = fresh[0];
    return { title: `Approval needed: ${a.title}`, body: `lane ${a.lane}${a.session_name ? ` · ${a.session_name}` : ""}`, level: "warning" };
  }
  return { title: `${fresh.length} approvals needed`, body: fresh.map((a) => a.title).join("\n"), level: "warning" };
}

export function readJson(storage, key) {
  try {
    return JSON.parse(storage.getItem(key));
  } catch {
    return null;
  }
}

export function writeJson(storage, key, value) {
  try {
    storage.setItem(key, JSON.stringify(value));
  } catch {}
}

export function ago(iso, now = Date.now()) {
  const s = Math.max(0, (now - Date.parse(iso)) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

/** How a link from orc opens: web links and local paths open, anything else is copied. */
export function linkAction(link, home) {
  if (/^https?:\/\//.test(link)) return { open: "url", target: link };
  if (link.startsWith("/")) return { open: "path", target: link };
  if (link.startsWith("~/")) return { open: "path", target: `${home}/${link.slice(2)}` };
  return { open: "copy", target: link };
}

/**
 * One pending approval's answer state: the picks, whether "write my own" is
 * picked, and what Cmd+Enter does. Free text is an answer only when "write my
 * own" is picked; the note is never an answer, it rides along or goes back as
 * a Reply.
 */
export class Answer {
  constructor(approval) {
    this.a = approval;
    this.picks = new Set();
    this.otherPicked = false;
    this.other = "";
    this.note = "";
  }
  get choice() {
    return this.a.kind === "choice";
  }
  get otherKey() {
    return this.a.allow_other ? (this.a.options?.length ?? 0) + 1 : null;
  }
  toggle(n) {
    if (!this.choice) return;
    if (n === "other" || n === this.otherKey) {
      if (!this.a.allow_other) return;
      this.otherPicked = !this.otherPicked;
      if (this.otherPicked && !this.a.multi) this.picks = new Set();
      return;
    }
    if (!this.a.options?.[n - 1]) return;
    if (this.a.multi) {
      if (this.picks.has(n)) this.picks.delete(n);
      else this.picks.add(n);
    } else {
      this.picks = this.picks.has(n) ? new Set() : new Set([n]);
      this.otherPicked = false;
    }
  }
  get answered() {
    return this.choice && (this.picks.size > 0 || (this.otherPicked && this.other.trim() !== ""));
  }
  /** Reply shows only for a note with nothing picked: a question or a redirect. */
  get canReply() {
    return this.note.trim() !== "" && !(this.choice && (this.picks.size > 0 || this.otherPicked));
  }
  /** The decision Cmd+Enter (or Cmd+Shift+Enter) takes, or an error to show. */
  submit(shift = false) {
    if (shift) return { decision: "deny" };
    if (!this.choice) return { decision: "approve" };
    if (this.answered) return { decision: "answer" };
    return { error: this.note.trim() ? "Nothing picked. Pick an answer to submit, or press Reply to send the note on its own." : "Nothing picked yet." };
  }
  /** orc's arguments for a decision. */
  args(decision) {
    const answer = decision === "answer";
    return {
      note: this.note,
      picks: answer ? [...this.picks].sort((x, y) => x - y) : [],
      other: answer && this.otherPicked ? this.other.trim() : "",
    };
  }
}
