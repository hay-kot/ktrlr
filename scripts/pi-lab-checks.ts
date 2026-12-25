// The checks of `scripts/pi-lab check`: a real pi with a real model behind this checkout's daemon.
//
//   scripts/pi-lab check                 all of them, one after the other
//   scripts/pi-lab check stop subagents  only these
//
// Each check has a session of its own and prints pass, fail or "not run" with the reason. It keeps what the
// conversation view showed under /var/tmp/ktrlr-<id>/pi-results/<check>.json, which `down` leaves in place, so a
// later run can be compared with it. A model decides what it calls, so read the kept view before you call a fail a bug.

import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

type Child = { id: string; title: string; status: string; last?: string; error?: string; started_at?: number; ended_at?: number; has_transcript?: boolean; can_stop?: boolean; stop_note?: string };
type Item = { id: string; kind: string; text?: string; not_sent?: unknown; event?: { kind: string }; tool?: { name: string; status: string; request?: string; kind?: string; nested_in?: string; input?: any; output?: unknown; subagents?: Child[] } };
type View = { status: string; error?: string; activity?: string; items: Item[]; queue?: { id: string; text: string }[]; agent_session_id?: string; extension_statuses?: Shown[]; extension_widgets?: Shown[] };
type Shown = { key: string; text: string };
type Transcript = { status: string; items: Item[]; truncated: boolean };
type Ask = { id: string; status: string; questions: { id: string }[] };

const lab = process.env.KTRLR_PI_LAB;
if (!lab || !existsSync(join(lab, "ktrlr/data/run/daemon.sock"))) {
  console.error("pi-lab: not up: scripts/pi-lab up [extension]...");
  process.exit(2);
}
const script = resolve(import.meta.dir, "pi-lab");
const results = `${lab}-results`;
const extensions = readFileSync(join(lab, "extensions"), "utf8");
const BASH = (command: string) => `Run this one bash command, in the foreground, and nothing else: ${command}`;

class NotRun extends Error {}

function run(...args: string[]): string {
  const out = Bun.spawnSync([script, ...args], { stderr: "pipe" });
  if (out.exitCode !== 0) throw new Error(`pi-lab ${args.slice(0, 3).join(" ")}: ${(out.stdout.toString() + out.stderr.toString()).trim().slice(0, 400)}`);
  return out.stdout.toString().trim();
}
const ktrl = (...args: string[]) => JSON.parse(run("ktrl", ...args));

async function until<T>(what: string, find: () => T | undefined | false, seconds = 120): Promise<T> {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await Bun.sleep(300)) {
    const found = find();
    if (found) return found;
  }
  throw new Error(`no ${what} within ${seconds} s`);
}

class Session {
  id: string;
  /** Its folder under the lab's `repos`. */
  repo: string;
  constructor(readonly name: string) {
    this.repo = `${name}-${Date.now()}`;
    this.id = run("session", this.repo);
  }
  view(): View {
    return ktrl("conversation", "show", this.id);
  }
  send(text: string) {
    ktrl("conversation", "send", this.id, text);
  }
  stop() {
    ktrl("conversation", "interrupt", this.id);
  }
  /** Stops `child`, or without it every subagent of the call that lists subagents last. */
  stopSubagent(child?: Child) {
    const call = this.view().items.filter((i) => i.tool?.subagents?.length).at(-1)!;
    ktrl("conversation", "subagent_stop", this.id, call.id, ...(child ? [child.id] : []));
  }
  /** The transcript of the subagent at place `at` among all that the view lists. */
  transcript(at = 0): Transcript {
    const listed = this.view().items.flatMap((i) => (i.tool?.subagents ?? []).map((child) => [i.id, child.id]));
    if (!listed[at]) throw new Error(`the view lists ${listed.length} subagents`);
    return ktrl("conversation", "subagent_show", this.id, ...listed[at]);
  }
  /** The stops of subagents that pi was sent. */
  stopsSent(): string[] {
    return this.log("noted").split("\n").filter((line) => line.includes("/subagents-stop")).map((line) => JSON.parse(line).sent.message);
  }
  idle(seconds?: number) {
    return until("end of the turn", () => { const view = this.view(); return view.status === "idle" && view; }, seconds);
  }
  /** Sends `text` and waits for the turn to end. Answers what the agent said last. */
  async turn(text: string): Promise<string> {
    this.send(text);
    const view = await this.idle();
    if (view.error) throw new Error(view.error);
    return view.items.filter((i) => i.kind === "assistant").at(-1)?.text ?? "";
  }
  /** Waits until a tool runs whose input holds `words`. A model can also decline and end its turn. */
  tool(words: string) {
    return until(`running tool with "${words}"`, () => {
      const view = this.view();
      const running = view.items.find((i) => i.tool?.status === "running" && JSON.stringify(i.tool.input).includes(words));
      if (!running && view.status === "idle") throw new NotRun(`the model did not run "${words}"`);
      return running;
    });
  }
  queue(text: string) {
    ktrl("conversation", "queue", this.id, crypto.randomUUID(), text);
  }
  /** What pi wrote to the daemon (`out`) or on stderr (`err`), or what the daemon sent it (`noted`). Reads files only, so it works without a daemon. */
  log(name: "out" | "err" | "noted"): string {
    const hosts = join(lab!, "ktrlr/data/conversation-hosts");
    return readdirSync(hosts).filter((host) => host.startsWith(this.id.replace("local/", ""))).map((host) => readFileSync(join(hosts, host, name), "utf8")).join("");
  }
  /** pi's session file: what the model was given. */
  model(): string {
    const id = this.view().agent_session_id!;
    const file = [...new Bun.Glob(`**/*_${id}.jsonl`).scanSync(join(lab!, "agent/sessions"))][0];
    if (!file) throw new Error(`no session file for ${id}`);
    return readFileSync(join(lab!, "agent/sessions", file), "utf8");
  }
  keep(note?: unknown) {
    mkdirSync(results, { recursive: true });
    writeFileSync(join(results, `${this.name}.json`), JSON.stringify({ extensions: extensions.trim().split("\n"), note, view: this.view() }, null, 2));
  }
}

/** The dialogs of pi's extensions, by their questions. */
const dialog = (view: View, question: string) => view.items.find((i) => i.tool?.name === "ask_person" && i.tool.input?.questions?.[0]?.question === question)?.tool;
const notices = (view: View) => view.items.filter((i) => i.kind === "notice").map((i) => i.text);
/** The answers ktrlr sent to pi's dialogs. */
const answered = (s: Session) => s.log("noted").split("\n").filter((line) => line.includes("extension_ui_response"));
/** Answers the dialog that asks `question` once it shows. */
async function answer(s: Session, question: string, text: string) {
  const { request } = await until(`dialog "${question}"`, () => { const tool = dialog(s.view(), question); return tool?.status === "asking" && tool; }, 20);
  ktrl("conversation", "answer", s.id, request!, "--answers", JSON.stringify({ answer: [text] }));
}

function assert(ok: unknown, what: string) {
  if (!ok) throw new Error(what);
}
function needs(extension: string) {
  if (!extensions.includes(extension) && !extensions.split("\n").includes("own")) throw new NotRun(`the lab is up without ${extension}`);
}
const users = (view: View) => view.items.filter((i) => i.kind === "user" && !i.not_sent).map((i) => i.text);
const waiting = (view: View) => (view.queue ?? []).map((q) => q.text).join("|");
const calls = (view: View) => view.items.filter((i) => i.tool?.name === "subagent").map((i) => i.tool!);
const children = (view: View) => view.items.flatMap((i) => i.tool?.subagents ?? []);
const open = (child: Child) => ["queued", "running"].includes(child.status);
/** What the model asked for decides whether a check of foreground children ran at all: pi-subagents starts them in the background unless told not to. */
const foreground = (view: View) => calls(view).filter((tool) => tool.input?.async === false && !tool.input?.action);
/** Those that asked for two children, as PARALLEL does. */
const pairs = (view: View) => foreground(view).filter(({ input }) => (typeof input.args === "string" ? JSON.parse(input.args) : input.args)?.tasks?.length === 2);
const PARALLEL = (first: string, second: string) =>
  `Call your subagent tool once, with exactly these arguments: workflow "parallel", async false, args {"tasks":[{"agent":"delegate","label":"First one","task":${JSON.stringify(first)}},{"agent":"delegate","label":"Second one","task":${JSON.stringify(second)}}]}. Then reply with only the word finished.`;
const ends = (view: View) => JSON.stringify(children(view).map((c) => [c.id, c.status, c.started_at, c.ended_at]));
/** Why a turn ended before a check saw two children at work. A call that asked for two and shows them wrong is a fail: only a model that did not make the call is a "not run". */
function neverAtWork(view: View, asked: Item["tool"][]): Error {
  return asked.length ? new Error(`the model asked for two subagents and the view never showed both at work: ${JSON.stringify(children(view))}`) : new NotRun("the model did not ask for two subagents");
}
/** Waits until two children of the calls that `asked` picks are at work. Those `before` do not count. */
function twoOpen(s: Session, asked: (view: View) => Item["tool"][], before: View = { status: "", items: [] }): Promise<View> {
  return until("two children at work", () => {
    const now = s.view();
    if (now.status === "idle") throw neverAtWork(now, asked(now).slice(asked(before).length));
    return children(now).slice(children(before).length).filter(open).length === 2 && now;
  });
}
/** Sends `text`, which asks for two children, and answers them at work, then the call after the turn. */
async function twoAtWork(s: Session, text: string, during?: () => void): Promise<{ live: Child[]; view: View }> {
  const before = s.view();
  const asked = (view: View) => view.items.filter((i) => i.tool?.input?.tasks?.length === 2).map((i) => i.tool!);
  s.send(text);
  const live = children(await twoOpen(s, asked, before)).slice(children(before).length);
  during?.();
  const view = await s.idle(180);
  return { live, view: { ...view, items: view.items.filter((i) => i.tool?.subagents?.length).slice(-1) } };
}
const states = (list: Child[]) => list.map((c) => `${c.title}: ${c.status}`).join(", ");
function restartDaemon() {
  run("daemon", "stop");
  run("daemon", "start");
}
/** Ends the lab's daemon as a crash does. */
async function killDaemon() {
  // The file has the shell that waits for the daemon.
  const shell = readFileSync(join(lab!, "daemon.pid"), "utf8").trim();
  const pid = Number(Bun.spawnSync(["pgrep", "-P", shell]).stdout.toString().trim());
  assert(pid > 1, "no daemon of the lab found");
  process.kill(pid, "SIGKILL");
  await until("end of the daemon", () => Bun.spawnSync(["ps", "-p", String(pid)]).exitCode !== 0, 10);
  rmSync(join(lab!, "ktrlr/data/run/daemon.sock"), { force: true });
}
const asks = (session: Session): Ask[] => ktrl("ask", "list", "--session", session.id).asks;

/** Sends `text`, which starts `count` subagents in the background, and answers the view once its turn is over and they are at work. */
async function launched(s: Session, text: string, count = 1): Promise<View> {
  s.send(text);
  const view = await until("subagents at work after the turn", () => {
    const now = s.view();
    if (now.status !== "idle") return false;
    if (!now.items.some((i) => i.tool?.name === "subagent" && !i.tool.input?.action)) throw new NotRun("the model started no background run");
    return children(now).length === count && now;
  }, 60);
  if (!children(view).some(open)) throw new NotRun(`the subagents ended before the turn did: ${states(children(view))}`);
  return view;
}
/** Waits until no subagent is open, and checks that all of them are on one row. */
async function allDone(s: Session, seconds = 120): Promise<View> {
  const view = await until("end of every subagent", () => { const now = s.view(); return !children(now).some(open) && now; }, seconds);
  oneRow(view);
  assert(children(view).every((c) => c.status === "done" && c.ended_at), JSON.stringify(children(view)));
  return view;
}
/** The view once the times of its subagents stay the same. pi-subagents first gives the time it launched a run or saw its end, and later the time its runner wrote. Its widget can repeat the first one until the package's next look at the run, which comes every 5 s. */
async function settled(s: Session): Promise<View> {
  for (let last = ""; ; await Bun.sleep(7_000)) {
    const now = s.view();
    if (ends(now) === last) return now;
    last = ends(now);
  }
}
function oneRow(view: View) {
  const rows = view.items.filter((i) => i.tool?.subagents?.length);
  assert(rows.length === 1, `the subagents are on ${rows.length} rows: ${JSON.stringify(rows.map((i) => [i.id, i.tool!.subagents]))}`);
}
const widgets = (s: Session) => s.log("out").split("\n").filter((line) => line.includes('"widgetKey":"subagent-async"') && line.includes('"widgetLines"'));
const LATE = (seconds: number) =>
  `Call your subagent tool once with async true: agent delegate, task 'Run the bash command sleep ${seconds}, then reply with only the word late.' Do not wait for it. Reply with only the word started.`;
const SCRIPT = 'Call your subagent tool once, with exactly these arguments: workflow "./wf.js", async true. You can read the file first. Do not wait for the workflow. Then reply with only the word started.';
const agent = (key: string, seconds: number, more = "") => `runs.run("${key}", { agent: "delegate", label: "The ${key} one", task: "Run the bash command sleep ${seconds}, then reply with only the word ${key}."${more} })`;
const TWO_LATE = (first: number, second: number) =>
  PARALLEL(`Run the bash command sleep ${first}, then reply with only the word one.`, `Run the bash command sleep ${second}, then reply with only the word two.`).replace("async false", "async true").replace("Then reply", "Do not wait for it. Then reply");
/** The view once `count` subagents run a tool and say that they can be stopped. */
const stoppable = (s: Session, count: number) =>
  until("subagents that can be stopped", () => { const now = s.view(); return children(now).filter((c) => c.status === "running" && c.can_stop && c.last).length === count && now; }, 60);
const said = (shown: Transcript) => shown.items.map((i) => i.text ?? `${i.tool?.name} ${i.tool?.status}`);
/** The transcript of a subagent at work, once it shows the command that runs. */
const atCommand = (s: Session, at = 0) =>
  until("running command in the transcript", () => { const shown = s.transcript(at); return ["queued", "running"].includes(shown.status) && shown.items.some((i) => i.tool?.status === "running" && JSON.stringify(i.tool.input).includes("sleep")) && shown; }, 60);
/** Checks that a transcript is whole: it starts with the task, has the command's end, and ends with the answer. */
function whole(shown: Transcript, answer: string, when: string) {
  const first = shown.items[0];
  assert(first?.kind === "user" && first.text?.includes("sleep") && !shown.items.some((i) => i.tool?.status === "running") && new RegExp(answer, "i").test(shown.items.at(-1)?.text ?? ""), `${when}: ${JSON.stringify(said(shown))}`);
}
const refusals = (s: Session) => s.log("out").split("\n").filter((line) => line.includes('"notifyType":"error"'));
/** The end of a background run, as the package tells its parent. */
const told = (s: Session) => until("notice of the run's end", () => /"customType":"subagent-notify"/.test(s.log("out")), 90);
/** Waits for the end of the run, and checks that the view shows the same after a restart and read back by a new pi, on one row. Answers the subagents and what pi was sent. */
async function sameAfterwards(s: Session, note: object): Promise<{ ended: string; sent: string[] }> {
  await told(s);
  await s.idle(60);
  const ended = await settled(s);
  restartDaemon();
  const after = await s.idle(30);
  // The logs go with the pi that a new one replaces.
  const [sent, refused] = [s.stopsSent(), refusals(s)];
  const loaded = await reopened(s);
  s.keep({ ...note, ended: children(ended), after: children(after), loaded: children(loaded), sent, refused });
  for (const [when, view] of [["at the end", ended], ["after a restart", after], ["from the file", loaded]] as const) {
    assert(states(children(view)) === states(children(ended)), `${when}: ${states(children(view))}, at the end: ${states(children(ended))}`);
    oneRow(view);
  }
  assert(!refused.length, `pi refused: ${refused.join(" ")}`);
  return { ended: states(children(ended)), sent };
}
const ps = (...args: string[]) => Bun.spawnSync(["ps", "-ww", ...args]).stdout.toString().trim();
/** The pi of this check. Your own pi runs on this machine too, so a process counts only when its host's command names the host's folder in the lab, and it writes to the file there itself. pi shows no environment to check: it sets its own process title. */
function piOf(s: Session): number {
  const hosts = join(lab!, "ktrlr/data/conversation-hosts");
  const own = readdirSync(hosts).filter((host) => host.startsWith(s.id.replace("local/", "")));
  if (own.length !== 1) throw new NotRun(`${own.length} hosts in the lab for this session`);
  const folder = join(hosts, own[0]);
  const host = JSON.parse(readFileSync(join(folder, "meta.json"), "utf8")).pid;
  const command = Number.isInteger(host) && host > 1 ? ps("-o", "command=", "-p", String(host)) : "";
  if (!command.includes(folder)) throw new NotRun(`process ${host} of meta.json is not the lab's host: ${command.slice(0, 120)}`);
  // The host's own watcher is a copy of the host, with the same command.
  const started = ps("-axo", "pid=,ppid=,command=").split("\n").map((line) => line.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/)!).filter((row) => row && Number(row[2]) === host && !row[3].includes(folder));
  const pis = started.filter(([, , , command]) => /(^|\/)pi( |$)/.test(command)).map(([, pid]) => Number(pid));
  if (pis.length !== 1) throw new NotRun(`the lab's host runs ${pis.length} pis: ${started.map(([, , , command]) => command.slice(0, 80)).join(" | ")}`);
  const files = Bun.spawnSync(["lsof", "-a", "-p", String(pis[0]), "-d", "1", "-Fn"]).stdout.toString();
  if (!files.split("\n").some((line) => line.startsWith("n") && line.endsWith(join(folder, "out")))) throw new NotRun(`process ${pis[0]} does not write to the lab's ${join(folder, "out")}`);
  return pis[0];
}

/** Asks pi-subagents for a method of its extension RPC, and answers what it said. */
async function rpc(s: Session, method: string, params: object): Promise<string> {
  const before = notices(s.view()).length;
  s.send(`/rpc ${method} ${JSON.stringify(params)}`);
  const reply = await until("reply of the package", () => notices(s.view()).slice(before).find((text) => text?.startsWith("got ")), 30);
  if (!reply.includes('"success":true')) throw new NotRun(`the package refused ${method}: ${reply.slice(0, 300)}`);
  return reply;
}
/** The folder of the workflow that the call of `s` started. */
function workflowFolder(s: Session): string {
  const folder = s.log("out").match(/"asyncDir":"([^"]+)"/)?.[1];
  if (!folder?.startsWith(`${lab}/`)) throw new NotRun(`the run's folder is not in the lab: ${folder}`);
  return folder;
}
/** A run that no call named ends while a workflow works. It has a row of its own, once, live and also after a restart and read back by a new pi. */
async function beside(s: Session): Promise<{ live: string[]; replayed: string[]; loaded: string[]; id: string }> {
  needs("pi-subagents");
  needsSteps();
  await launched(s, TWO_LATE(50, 55), 2);
  const reply = await rpc(s, "spawn", { agent: "delegate", task: "Run the bash command sleep 5, then reply with only the word alone." });
  const run = reply.match(/"(?:asyncId|runId)":"([\w-]+)"/)?.[1];
  if (!run) throw new NotRun(`the reply names no run: ${reply.slice(0, 300)}`);
  const id = `run-${run}`;
  const row = (view: View) => view.items.find((i) => i.id === id)?.tool?.subagents;
  const between = await until("row of the lone run", () => { const now = s.view(); return row(now)?.[0]?.status === "done" && now; }, 60);
  if (children(between).filter(open).length !== 2) throw new NotRun(`the workflow ended first: ${states(children(between))}`);
  await until("end of the workflow", () => !children(s.view()).some(open), 120);
  await s.idle(60);
  const ended = await settled(s);
  restartDaemon();
  await s.idle(30);
  const replayed = await until("row after the restart", () => { const now = s.view(); return row(now) && now; }, 20);
  const loaded = await reopened(s);
  s.keep({ between: children(between), ended: ended.items, replayed: replayed.items, loaded: loaded.items });
  for (const [when, view] of Object.entries({ live: ended, "after a restart": replayed, "read back": loaded })) {
    const rows = view.items.filter((i) => i.tool?.subagents?.length);
    assert(rows.length === 2 && rows[1].id === id && rows[0].tool!.subagents!.length === 2, `${when}: ${JSON.stringify(rows.map((i) => [i.id, states(i.tool!.subagents!)]))}`);
    assert(rows.every((i) => i.tool!.subagents!.every((child) => child.status === "done")), `${when}: ${states(children(view))}`);
  }
  // A call that another tool made is not a row of its own, and pi's session file does not always have it.
  const order = (view: View) => view.items.filter((i) => (i.kind === "tool" && !i.tool?.nested_in) || i.kind === "assistant").map((i) => i.id);
  return { live: order(ended), replayed: order(replayed), loaded: order(loaded), id };
}

/** The run of the subagent `key` in the status file of the workflow in `folder`. */
function childRun(folder: string, key: string): string | undefined {
  const file = join(folder, "status.json");
  return existsSync(file) ? JSON.parse(readFileSync(file, "utf8")).steps?.find((step: { workflowKey?: string }) => step.workflowKey === key)?.runId : undefined;
}
/** The process that runs the lone subagent whose run is in `folder`. Your own subagents run on this machine too, so it counts only when it has the lab's agent folder in its environment. */
function runnerOf(folder: string): number {
  const { pid, mode } = JSON.parse(readFileSync(join(folder, "status.json"), "utf8"));
  // The pid of a workflow is that of its pi.
  if (mode !== "single" || !Number.isInteger(pid) || pid <= 1) throw new NotRun(`the run in ${folder} is ${mode} with process ${pid}`);
  if (!`${ps("-E", "-o", "command=", "-p", String(pid))} `.includes(` PI_CODING_AGENT_DIR=${lab}/agent `)) throw new NotRun(`process ${pid} is not the lab's`);
  return pid;
}

/** What pi-subagents reads from its own config when pi starts. A check without one runs on the package's defaults. */
const packageConfig: Record<string, object> = {
  widgetless: { asyncWidget: false },
  besidequiet: { asyncWidget: false },
  // The package takes a chain as data only when scripts are off.
  chain: { disabledFeatures: ["workflow-scripts"] },
};
function configurePackage(name: string) {
  const folder = join(lab!, "agent/extensions/subagent");
  rmSync(join(folder, "config.json"), { force: true });
  if (!packageConfig[name]) return;
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, "config.json"), JSON.stringify(packageConfig[name]));
}

/** Settings that a check's pi needs. pi reads them when it starts, so they are written before its session. */
const settings: Record<string, object> = {
  steps: { defaultTools: ["+ls", "+find"] },
  compact: { compaction: { keepRecentTokens: 1 } },
};
function addSettings(more: object) {
  const file = join(lab!, "agent/settings.json");
  writeFileSync(file, JSON.stringify({ ...JSON.parse(readFileSync(file, "utf8")), ...more }, null, 2));
}
function needsCore() {
  if (!existsSync(join(lab!, "hc"))) throw new NotRun("the lab is up without --core");
}
/** The pids of what works in the session's folder: its agent, in either view, and the shell of its terminal. By folder, because pi writes its title over the environment that ps would show. */
function processesOf(s: Session): string[] {
  const lines = Bun.spawnSync(["lsof", "-a", "-d", "cwd", "-Fpn"]).stdout.toString().split("\n");
  return lines.flatMap((line, at) => (line.startsWith("n") && line.endsWith(join(lab!, "repos", s.repo)) ? [lines.slice(0, at).findLast((before) => before.startsWith("p"))!.slice(1)] : []));
}
/** The pid of the lab's own core, never of another one: the parent of the process that holds a socket in the lab's folder. */
function coreOfLab(): number | undefined {
  const lines = Bun.spawnSync(["ps", "-axww", "-o", "ppid=,command="]).stdout.toString().split("\n");
  const holder = lines.find((line) => line.includes(` hold --socket ${join(lab!, "state")}/`));
  const pid = Number(holder?.trim().split(" ")[0]);
  return pid > 1 ? pid : undefined;
}
type Shell = { address: string; name?: string; role?: string; state?: string };
const terminalsOf = (s: Session): Shell[] => ktrl("session", "show", s.id).terminals ?? [];
function needsSteps() {
  if (!extensions.includes("pi-lab-steps.ts")) throw new NotRun("the lab is up without scripts/pi-lab-steps.ts");
}
const dividers = (view: View) => view.items.filter((i) => i.event?.kind === "compacted").map((i) => i.text);
/** Ends the conversation and opens it again. A new pi has no records yet, so the view comes from the session file. */
async function reopened(s: Session): Promise<View> {
  ktrl("conversation", "close", s.id, "--agent", "pi");
  ktrl("session", "open", s.id, "agent");
  ktrl("conversation", "switch", s.id, "conversation");
  return until("conversation from its file", () => { const view = s.view(); return view.items.length > 0 && view; }, 30);
}
/** The `live` view has one divider, and so has the view after a restart and when a new pi starts on the session file. */
async function oneDivider(s: Session, live: View) {
  restartDaemon();
  const after = await s.idle(30);
  const loaded = await reopened(s);
  s.keep({ live: dividers(live), after: dividers(after), loaded: dividers(loaded) });
  assert(dividers(live).length === 1 && dividers(live)[0], `live: ${JSON.stringify(dividers(live))}, from the file: ${JSON.stringify(dividers(loaded))}`);
  for (const [when, view] of [["after a restart", after], ["from the file", loaded]] as const) assert(JSON.stringify(dividers(view)) === JSON.stringify(dividers(live)), `${when}: ${JSON.stringify(dividers(view))}`);
}

const checks: Record<string, (s: Session) => Promise<string>> = {
  /** A turn on the model. */
  async turn(s) {
    const said = await s.turn("Reply with only the word ready.");
    assert(/ready/i.test(said), `the agent said ${JSON.stringify(said)}`);
    return "one turn, one answer";
  },

  /** A message sent during a bash call comes back at a Stop, once, and the model never gets it. */
  async stop(s) {
    s.send(BASH("sleep 25"));
    await s.tool("sleep 25");
    s.send("Say the word mango.");
    await until("queue_update with the message", () => s.log("out").includes('"steering":["Say the word mango."]'), 10);
    s.stop();
    const stopped = await s.idle(20);
    assert((stopped.queue ?? []).map((q) => q.text).join("|") === "Say the word mango.", `the queue holds ${JSON.stringify(stopped.queue)}`);
    assert(users(stopped).length === 1, `the feed holds ${JSON.stringify(users(stopped))}`);
    ktrl("conversation", "queue_remove", s.id, stopped.queue![0].id);
    const said = await s.turn("Reply with only the word done.");
    assert(/done/i.test(said), `the agent said ${JSON.stringify(said)}`);
    assert(!s.model().includes("mango"), "the model got the message");
    return "back once, first in the queue, and not in what the model got";
  },

  /** The ask tool's question reaches ktrlr, its answer reaches pi, and a Stop ends a question that waits. */
  async ask(s) {
    needs("ask-user-question");
    const question = "Use your ask_user_question tool to ask me one question: red or blue? Then reply with only my pick.";
    s.send(question);
    const ask = await until("question", () => asks(s)[0]);
    ktrl("ask", "answer", ask.id, "blue");
    const answered = await s.idle();
    const said = answered.items.filter((i) => i.kind === "assistant").at(-1)?.text ?? "";
    assert(/blue/i.test(said), `the agent said ${JSON.stringify(said)}`);
    s.send(question);
    await until("second question", () => asks(s)[0]);
    s.stop();
    const stopped = await s.idle(20);
    assert(!stopped.error, `the stop left an error: ${stopped.error}`);
    await until("end of the question", () => asks(s).length === 0, 10);
    assert(!stopped.items.some((i) => i.tool && ["running", "asking"].includes(i.tool.status)), "a tool still runs after the stop");
    assert(/ready/i.test(await s.turn("Reply with only the word ready.")), "no turn after the stop");
    return "asked, answered, and stopped while it waited";
  },

  /** One foreground subagent is one finished child of its call. */
  async subagents(s) {
    needs("pi-subagents");
    await s.turn("Call your subagent tool once, with async false: agent delegate, task 'Reply with only the word pong.' Then reply with only its answer.");
    const front = s.view();
    const [call] = foreground(front);
    if (!call) throw new NotRun("the model started no foreground subagent");
    s.keep();
    const listed = JSON.stringify(call.subagents);
    assert(call.kind === "agent" && call.subagents?.length === 1, `the call is ${call.kind} with ${listed}`);
    assert(call.subagents![0].status === "done" && call.subagents![0].title && call.subagents![0].title !== "Subagent", `its child is ${listed}`);
    return `one child, done: ${call.subagents![0].title}`;
  },

  /** A background subagent is at work after its turn, over a restart of the daemon in the middle, and ends on the call that started it. */
  async background(s) {
    needs("pi-subagents");
    await launched(s, LATE(25));
    const live = await settled(s);
    restartDaemon();
    const resumed = await s.idle(30);
    await allDone(s);
    const ended = await settled(s);
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ live: children(live), resumed: children(resumed), ended: children(ended), after: children(after) });
    assert(widgets(s).length, "pi-subagents showed no widget");
    assert(children(resumed)[0]?.status === "running" && children(resumed)[0].started_at === children(live)[0].started_at, `before the restart ${JSON.stringify(children(live))}, after it ${JSON.stringify(children(resumed))}`);
    assert(ends(after) === ends(ended), `before the second restart ${ends(ended)}, after it ${ends(after)}`);
    return "at work after the turn and over a restart, then done on its call, also after a second restart";
  },

  /** A background workflow of two agents: each one's state is its own. */
  async workflow(s) {
    needs("pi-subagents");
    await launched(s, PARALLEL("Run the bash command sleep 10, then reply with only the word one.", "Run the bash command sleep 20, then reply with only the word two.").replace("async false", "async true").replace("Then reply", "Do not wait for it. Then reply"), 2);
    const between = await until("one done and one at work", () => { const now = s.view(); return states(children(now)) === "First one: done, Second one: running" && now; }, 60);
    const ended = await allDone(s);
    s.keep({ between: children(between), ended: children(ended) });
    return "one done while the other worked, then both, on one row";
  },

  /** A background subagent opens while it works, and again after its end, and pi is sent nothing for it. */
  async showchild(s) {
    needs("pi-subagents");
    await launched(s, LATE(25));
    const sent = s.log("noted");
    const live = await atCommand(s);
    assert(s.log("noted") === sent, "an open sent pi something");
    await allDone(s);
    const ended = s.transcript();
    s.keep({ live, ended });
    whole(ended, "late", "at the end");
    return `at work with ${said(live).length} items, then whole with ${said(ended).length}; pi was sent nothing for it`;
  },

  /** Each of two that pi waits for has its own transcript during the turn, and the turn goes on. */
  async showforeground(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 25, then reply with only the word one.", "Run the bash command sleep 26, then reply with only the word two."));
    await twoOpen(s, pairs);
    const live = [await atCommand(s, 0), await atCommand(s, 1)];
    const during = s.view().status;
    const view = await s.idle(120);
    const ended = [s.transcript(0), s.transcript(1)];
    s.keep({ live, during, children: children(view), ended });
    assert(during === "working", `the turn was ${during} after the opens`);
    assert(!said(live[0]).join().includes("sleep 26") && !said(live[1]).join().includes("sleep 25,"), "the two transcripts are mixed up");
    whole(ended[0], "one", "the first at the end");
    whole(ended[1], "two", "the second at the end");
    return "both opened during the turn, which went on, and are whole after it";
  },

  /** One detached from its call opens while it works on in the background. */
  async showdetached(s) {
    needs("pi-subagents");
    s.send("Call your subagent tool once, with async false: agent delegate, task 'Run the bash command sleep 35, then reply with only the word late.' If it is detached, do not wait for it and do not ask for its status. Then reply with only the word started.");
    await until("subagent at its command", () => {
      const now = s.view();
      if (now.status === "idle" && !foreground(now).length) throw new NotRun("the model started no foreground subagent");
      return children(now)[0]?.last?.includes("sleep");
    }, 60);
    s.send("/subagents-detach");
    const view = await s.idle(60);
    assert(children(view)[0]?.status === "running", `after the detach: ${JSON.stringify(children(view))}`);
    const live = await atCommand(s);
    await until("end of the subagent", () => !children(s.view()).some(open), 90);
    const ended = s.transcript();
    s.keep({ live, ended });
    whole(ended, "late", "at the end");
    return "at work after the detach, then whole";
  },

  /** A fork starts from a copy of the conversation, which its transcript leaves out. */
  async showfork(s) {
    needs("pi-subagents");
    await s.turn("Remember the word plum. Reply with only the word noted.");
    await launched(s, LATE(20).replace("async true:", "async true and context fork:"));
    const live = await atCommand(s);
    await allDone(s);
    const ended = s.transcript();
    s.keep({ live, ended, forks: [...new Bun.Glob("**/forks/**/*.jsonl").scanSync(join(lab!, "agent/sessions"))].length });
    if (![...new Bun.Glob("**/forks/**/*.jsonl").scanSync(join(lab!, "agent/sessions"))].some((file) => file.includes(s.view().agent_session_id!))) throw new NotRun("the model did not ask for a fork");
    for (const shown of [live, ended]) assert(!said(shown).some((text) => text.includes("Remember the word plum")), `the parent's messages show: ${JSON.stringify(said(shown))}`);
    whole(ended, "late", "at the end");
    return "its own task, command and answer, and nothing of the parent";
  },

  /** Without pi, in a new daemon, and with the folder of the run gone, the transcript is the same. */
  async showlater(s) {
    needs("pi-subagents");
    await launched(s, LATE(12));
    await allDone(s);
    await told(s);
    await s.idle(60);
    const ended = s.transcript();
    const folder = s.log("out").match(/"asyncDir":"([^"]+)"/)?.[1];
    if (!folder?.startsWith(`${lab}/`)) throw new NotRun(`the run's folder is not in the lab: ${folder}`);
    process.kill(piOf(s), "SIGKILL");
    await until("stopped conversation", () => s.view().status === "stopped", 20);
    rmSync(folder, { recursive: true });
    restartDaemon();
    const later = s.transcript();
    s.keep({ ended, later });
    whole(later, "late", "later");
    assert(JSON.stringify(said(later)) === JSON.stringify(said(ended)), `at the end ${JSON.stringify(said(ended))}, later ${JSON.stringify(said(later))}`);
    return "the same without pi, in a new daemon and with the run's folder gone";
  },

  /** A subagent that its workflow starts long after ktrlr first looked at the run opens while it works. */
  async showlate(s) {
    needs("pi-subagents");
    writeFileSync(join(lab!, "repos", s.repo, "wf.js"), `const first = await ${agent("first", 12)};\nconst second = await ${agent("second", 30)};\nreturn second.output;\n`);
    await launched(s, SCRIPT);
    const second = () => children(s.view()).find((child) => child.id === "second");
    await until("second subagent at work", () => second()?.status === "running", 60);
    await until("transcript of the second subagent", () => second()?.has_transcript, 15);
    const live = await atCommand(s, 1);
    assert(second()?.status === "running" && !s.log("out").includes('"customType":"subagent-notify"'), "the run had ended when the transcript opened");
    await allDone(s);
    const ended = s.transcript(1);
    s.keep({ live, ended });
    whole(ended, "second", "at the end");
    return `at work with ${said(live).length} items while the run went on, then whole with ${said(ended).length}`;
  },

  /** A subagent that failed and that the resumed workflow runs again opens as its new try, while that works and after it. */
  async showresumed(s) {
    needs("pi-subagents");
    writeFileSync(join(lab!, "repos", s.repo, "wf.js"), `const all = await Promise.all([${agent("again", 20)}, ${agent("steady", 90)}]);\nreturn all.map((one) => one.output).join(" ");\n`);
    await launched(s, SCRIPT, 2);
    const place = (key: string) => children(s.view()).findIndex((child) => child.id === key);
    const status = (key: string) => children(s.view())[place(key)]?.status;
    await until("transcript of the subagent", () => children(s.view())[place("again")]?.has_transcript, 15);
    const first = await atCommand(s, place("again"));
    const old = s.log("out").match(/"asyncDir":"([^"]+)"/)?.[1];
    if (!old?.startsWith(`${lab}/`)) throw new NotRun(`the run's folder is not in the lab: ${old}`);
    const firstRun = childRun(old, "again");
    process.kill(runnerOf(join(old, "..", firstRun!)), "SIGKILL");
    await until("failed subagent beside one at work", () => status("again") === "failed" && status("steady") === "running", 45).catch((error) => { throw new NotRun(`${error.message}: ${states(children(s.view()))}`); });
    const rows = (view: View) => view.items.filter((i) => i.tool?.subagents?.length).map((i) => [i.id, states(i.tool!.subagents!)]);
    const before = rows(s.view());
    process.kill(piOf(s), "SIGKILL");
    await until("stopped conversation", () => s.view().status === "stopped", 20);
    await reopened(s);
    const next = await until("resumed workflow", () => s.model().match(/Auto-resumed as ([\w-]+)/)?.[1], 60).catch((error) => { throw new NotRun(error.message); });
    const secondRun = await until("new run of the failed subagent", () => { const run = childRun(join(old, "..", next), "again"); return run !== firstRun && run; }, 60).catch((error) => { throw new NotRun(error.message); });

    const tools = (shown: Transcript) => shown.items.filter((i) => i.tool).map((i) => i.id);
    const isNew = (shown: Transcript) => tools(shown).length > 0 && !tools(shown).some((id) => tools(first).includes(id));
    const opened = s.transcript(place("again"));
    const live = await until("new try in the transcript while it works", () => { const shown = s.transcript(place("again")); return shown.status === "running" && isNew(shown) && shown; }, 30);
    await until("end of both subagents", () => status("again") === "done" && status("steady") === "done", 150);
    const after = rows(await settled(s));
    const ended = s.transcript(place("again"));
    const steady = s.transcript(place("steady"));
    const notices = s.model().split("\n").filter((line) => line.includes('"customType":"subagent-notify"')).map((line) => JSON.parse(line).details);
    // A new daemon hears every message of pi again before it reads a file of a run, and a new pi has only its own session file.
    restartDaemon();
    const replayed = rows(await s.idle(30));
    const readBack = rows(await reopened(s));
    s.keep({ firstRun, secondRun, before, after, replayed, readBack, notices, first, opened, live, ended, steady });
    assert(isNew(ended), `at the end it shows the first try: ${JSON.stringify(said(ended))}`);
    whole(ended, "again", "the new try at the end");
    whole(steady, "steady", "the one that went on");
    for (const [when, shown] of Object.entries({ "after the kill": before, "at the end": after, "after a restart": replayed, "read back": readBack })) {
      assert(shown.length === 1, `${when} the subagents are on ${shown.length} rows: ${JSON.stringify(shown)}`);
    }
    assert(JSON.stringify(replayed) === JSON.stringify(after) && JSON.stringify(readBack) === JSON.stringify(after), `at the end ${JSON.stringify(after)}, after a restart ${JSON.stringify(replayed)}, read back ${JSON.stringify(readBack)}`);
    return `the first try was killed; the new one opened at work${isNew(opened) ? "" : ", after its first try showed for a moment,"} and is whole after it, as is the one that went on; one row throughout, also after a restart and read back`;
  },

  /** One subagent of a background workflow stops while the other goes on to its end. */
  async stopchild(s) {
    needs("pi-subagents");
    await launched(s, TWO_LATE(60, 35), 2);
    const live = await stoppable(s, 2);
    s.stopSubagent(children(live)[0]);
    s.stopSubagent(children(live)[0]);
    const between = await until("one stopped and one at work", () => { const now = s.view(); return states(children(now)) === "First one: stopped, Second one: running" && now; }, 30);
    const { ended, sent } = await sameAfterwards(s, { live: children(live), between: children(between) });
    assert(ended === "First one: stopped, Second one: done", ended);
    assert(sent.length === 1, `pi was sent ${sent.join(", ")}`);
    return `one stopped, the other ran on and is done; pi was sent ${sent[0]}`;
  },

  /** A stop of the call ends both subagents of its workflow, and neither gets a row of its own. */
  async stopworkflow(s) {
    needs("pi-subagents");
    await launched(s, TWO_LATE(60, 60), 2);
    const live = await stoppable(s, 2);
    s.stopSubagent();
    const { ended, sent } = await sameAfterwards(s, { live: children(live) });
    assert(ended === "First one: stopped, Second one: stopped", ended);
    assert(sent.length === 1, `pi was sent ${sent.join(", ")}`);
    return `both stopped on one row; pi was sent ${sent[0]}`;
  },

  /** A stop of a single background run ends it as stopped, not as failed. */
  async stoprun(s) {
    needs("pi-subagents");
    await launched(s, LATE(60));
    const live = await stoppable(s, 1);
    s.stopSubagent(children(live)[0]);
    const { ended, sent } = await sameAfterwards(s, { live: children(live) });
    assert(ended.endsWith(": stopped") && !ended.includes(": failed"), ended);
    assert(sent.length === 1, `pi was sent ${sent.join(", ")}`);
    return `stopped; pi was sent ${sent[0]}`;
  },

  /** A stop in the middle of a turn ends neither the turn nor the wait of the queue. */
  async stopbusy(s) {
    needs("pi-subagents");
    await launched(s, TWO_LATE(90, 90), 2);
    await stoppable(s, 2);
    s.send(BASH("sleep 25"));
    await s.tool("sleep 25");
    s.queue("Reply with only the word mango.");
    s.stopSubagent(children(s.view())[0]);
    const during = await until("one stopped", () => { const now = s.view(); return states(children(now)) === "First one: stopped, Second one: running" && now; }, 20);
    s.keep({ during });
    const works = (view: View) => view.items.some((i) => i.tool?.status === "running" && JSON.stringify(i.tool.input).includes("sleep 25"));
    const ran = during.items.find((i) => JSON.stringify(i.tool?.input ?? "").includes("sleep 25"))?.tool?.status;
    if (!works(during) && ran === "done") throw new NotRun("the command ended before the subagent did");
    assert(during.status === "working" && works(during) && waiting(during) === "Reply with only the word mango.", `with the subagent stopped: ${during.status}, queue ${JSON.stringify(during.queue)}`);
    await until("queued message after the turn", () => s.model().includes("mango") && !waiting(s.view()) && s.view().status === "idle", 90);
    const bash = s.view().items.find((i) => JSON.stringify(i.tool?.input ?? "").includes("sleep 25"));
    assert(bash?.tool?.status === "done", `the command ended as ${bash?.tool?.status}`);
    s.stopSubagent();
    await until("end of the other", () => !children(s.view()).some(open), 30);
    s.keep({ during, ended: children(s.view()), sent: s.stopsSent(), refusals: refusals(s) });
    assert(states(children(s.view())) === "First one: stopped, Second one: stopped" && !refusals(s).length, `${states(children(s.view()))}; ${refusals(s).join(" ")}`);
    return "the command ran to its end, then the queued message went; the other subagent stopped later";
  },

  /** A stop of a subagent that has ended is no error, and pi is sent nothing. */
  async stopended(s) {
    needs("pi-subagents");
    await launched(s, LATE(5));
    const ended = await allDone(s);
    await s.idle(60);
    s.stopSubagent(children(ended)[0]);
    s.stopSubagent();
    // A stop would reach pi at once. The turn after it gives pi the time to answer.
    await s.turn("Reply with only the word ready.");
    assert(!s.stopsSent().length && !refusals(s).length, `pi was sent ${s.stopsSent().join(", ")}`);
    return "no error, and nothing sent";
  },

  /** pi waits for these: one of several has a run of its own and can stop, a lone one cannot and says why. */
  async stopforeground(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 60, then reply with only the word one.", "Run the bash command sleep 25, then reply with only the word two."));
    await twoOpen(s, pairs);
    const live = await until("stop of the first", () => { const now = s.view(); return children(now)[0]?.can_stop && children(now)[0].status === "running" && now; }, 30);
    // The view does not say what a foreground child of several does, so give it the time to start.
    await Bun.sleep(5000);
    s.stopSubagent(children(live)[0]);
    const between = await until("one stopped and one at work", () => { const now = s.view(); return states(children(now)) === "First one: stopped, Second one: running" && now; }, 30).catch((error) => { s.keep({ live: children(live), now: children(s.view()), sent: s.stopsSent(), refusals: refusals(s) }); throw error; });
    const ended = await s.idle(120);
    s.keep({ live: children(live), between: children(between), ended: children(ended), sent: s.stopsSent(), refusals: refusals(s) });
    assert(states(children(ended)) === "First one: stopped, Second one: done" && !refusals(s).length, `${states(children(ended))}; ${refusals(s).join(" ")}`);

    const sent = s.stopsSent().length;
    s.send("Call your subagent tool once, with async false: agent delegate, task 'Run the bash command sleep 15, then reply with only the word pong.' Then reply with only its answer.");
    const lone = await until("lone subagent at work", () => {
      const now = s.view();
      if (now.status === "idle" && foreground(now).length < 2) throw new NotRun("the model started no lone foreground subagent");
      const child = children(now)[2];
      return child && open(child) && child;
    }, 60);
    let refused = "";
    try { s.stopSubagent(lone); } catch (error) { refused = String(error); }
    await s.idle(60);
    assert(!lone.can_stop && lone.stop_note && refused.includes(lone.stop_note), `the lone one: ${JSON.stringify(lone)}, refused with ${refused}`);
    assert(s.stopsSent().length === sent, "pi was sent a stop of the lone one");
    return `one of two stopped and the other is done; a lone one cannot: ${lone.stop_note}`;
  },

  /** A background chain: the second agent starts after the first has ended. */
  async chain(s) {
    needs("pi-subagents");
    s.send('Call your subagent tool once, with exactly these arguments: async true, chain [{"agent":"delegate","task":"Run the bash command sleep 8, then reply with only the word one."},{"agent":"delegate","task":"Run the bash command sleep 8, then reply with only the word two."}]. Do not wait for it. Then reply with only the word started.');
    const seen: string[] = [];
    const ended = await until("end of both steps", () => {
      const now = s.view();
      const at = children(now).map((c) => c.status).join(" ");
      if (at && at !== seen.at(-1)) seen.push(at);
      if (now.status === "idle" && !calls(now).some((tool) => tool.input?.chain)) throw new NotRun("the model started no chain");
      return at === "done done" && now;
    });
    s.keep({ seen });
    oneRow(ended);
    assert(seen.some((at) => at.startsWith("running")) && seen.includes("done running"), `the steps went ${seen.join(", ")}`);
    return `the steps went: ${seen.join(", ")}`;
  },

  /** With the package's widget off, the status file says how the run goes. */
  async widgetless(s) {
    needs("pi-subagents");
    await launched(s, LATE(15));
    const working = await until("last step from the status file", () => { const now = s.view(); return children(now)[0].last?.includes("sleep 15") && open(children(now)[0]) && now; }, 30);
    const ended = await allDone(s);
    s.keep({ working: children(working), ended: children(ended) });
    assert(!widgets(s).length, "pi-subagents sent its widget although asyncWidget is false");
    return `no widget in pi's output; at work with "${children(working)[0].last}", then done`;
  },

  /** pi goes first: its subagents go on, those of a workflow too, and end as their status files say. */
  async gone(s) {
    needs("pi-subagents");
    await launched(s, PARALLEL("Run the bash command sleep 25, then reply with only the word one.", "Run the bash command sleep 35, then reply with only the word two.").replace("async false", "async true").replace("Then reply", "Do not wait for it. Then reply"), 2);
    await until("both at work", () => children(s.view()).filter((c) => c.last).length === 2, 60);
    process.kill(piOf(s), "SIGKILL");
    await until("stopped conversation", () => s.view().status === "stopped", 20);
    await until("first subagent done and the other at work", () => states(children(s.view())) === "First one: done, Second one: running", 90);
    restartDaemon();
    const ended = await allDone(s);
    // The new pi takes the workflow up again under another id, so both runs speak for the same subagents.
    const loaded = await reopened(s);
    await until("end of the resumed workflow", () => /"customType":"subagent-notify"/.test(s.model()), 120);
    await s.idle(60);
    const after = await settled(s);
    s.keep({ ended: children(ended), loaded: children(loaded), after: children(after), resumed: /Auto-resumed as/.test(s.model()) });
    for (const view of [loaded, after]) {
      oneRow(view);
      assert(states(children(view)) === "First one: done, Second one: done", `read back: ${JSON.stringify(children(view))}`);
    }
    return "both went on without pi, over a restart too, and each ended done, also read back from pi's file";
  },

  /** A subagent that its workflow did not wait for stays on the call that started the workflow. */
  async outlives(s) {
    needs("pi-subagents");
    writeFileSync(join(lab!, "repos", s.repo, "wf.js"), `await ${agent("slow", 40, ", async: true")};\nconst quick = await ${agent("quick", 4)};\nreturn quick.output;\n`);
    await launched(s, SCRIPT, 2);
    await until("end of the workflow", () => /"customType":"subagent-notify"/.test(s.log("out")), 60);
    const rows: string[] = [];
    await until("end of the slow one", () => {
      const now = s.view();
      const at = JSON.stringify(now.items.filter((i) => i.tool?.subagents?.length).map((i) => states(i.tool!.subagents!)));
      if (at !== rows.at(-1)) rows.push(at);
      return !children(now).some(open) && now;
    });
    const ended = await settled(s);
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ rows });
    assert(JSON.stringify(rows) === JSON.stringify(['["The slow one: running, The quick one: done"]', '["The slow one: done, The quick one: done"]']), `the rows went ${rows.join(" then ")}`);
    assert(ends(after) === ends(ended), `before the restart ${ends(ended)}, after it ${ends(after)}`);
    return "at work on its call after the workflow ended, then done, with no row of its own";
  },

  /** An agent that outlived its workflow is paused. It keeps the start its own file gives, also after a restart and read back by a new pi. */
  async outlivespaused(s) {
    needs("pi-subagents");
    needsSteps();
    writeFileSync(join(lab!, "repos", s.repo, "wf.js"), `await ${agent("slow", 90, ", async: true")};\nconst quick = await ${agent("quick", 4)};\nreturn quick.output;\n`);
    await launched(s, SCRIPT, 2);
    await told(s);
    const folder = workflowFolder(s);
    const run = childRun(folder, "slow");
    if (!run) throw new NotRun("the workflow's file does not name the slow one");
    await rpc(s, "interrupt", { runId: run });
    const slow = (view: View) => children(view).find((child) => child.id === "slow")!;
    await until("end of the slow one", () => !open(slow(s.view())), 60);
    await s.idle(60);
    const ended = await settled(s);
    const read = (at: string) => JSON.parse(readFileSync(join(at, "status.json"), "utf8"));
    const own = read(join(folder, "..", run));
    const step = read(folder).steps.find((one: { workflowKey?: string }) => one.workflowKey === "slow");
    if (own.state !== "paused") throw new NotRun(`the slow one is ${own.state}, not paused`);
    restartDaemon();
    const replayed = await s.idle(30);
    const loaded = await reopened(s);
    const starts = [ended, replayed, loaded].map((view) => slow(view).started_at);
    s.keep({ own, step, ended: children(ended), replayed: children(replayed), loaded: children(loaded) });
    [ended, replayed, loaded].forEach(oneRow);
    assert(starts.every((at) => at === own.startedAt), `its file says ${own.startedAt} and its workflow ${step.startedAt}; live, after a restart and read back: ${starts.join(", ")}`);
    return `paused on its call with the start of its own file, ${own.startedAt - step.startedAt} ms after the one its workflow gives, also after a restart and read back`;
  },

  /** A run of its own beside a workflow: the widget lists it at work. */
  async beside(s) {
    await beside(s);
    return "a row of its own beside the workflow's, once, also after a restart and read back";
  },

  /** As `beside`, but without the widget only its message tells of it, and that waits for the workflow's file. */
  async besidequiet(s) {
    const { live, replayed, loaded, id } = await beside(s);
    assert(!widgets(s).length, "pi-subagents sent its widget although asyncWidget is false");
    assert(JSON.stringify(replayed) === JSON.stringify(live) && JSON.stringify(loaded) === JSON.stringify(live), `the order live ${live}, after a restart ${replayed}, read back ${loaded}`);
    return `without the widget it has its row too, at place ${live.indexOf(id) + 1} of ${live.length}, also after a restart and read back`;
  },

  /** A run that a slash command started has one row, named by its task. */
  async slash(s) {
    needs("pi-subagents");
    s.send("/run delegate Run the bash command sleep 12, then reply with only the word late. --bg");
    const working = await until("named row at work", () => { const [child] = children(s.view()); return child?.status === "running" && child.title.startsWith("Run the bash command") && s.view(); }, 60);
    oneRow(working);
    const ended = await allDone(s);
    s.keep();
    return `one row, at work and then done: ${children(ended)[0].title}`;
  },

  /** With pi gone, a run that a slash command started still has its row after a restart: pi's session file names the run. */
  async slashgone(s) {
    needs("pi-subagents");
    s.send("/run delegate Run the bash command sleep 30, then reply with only the word late. --bg");
    await until("row at work", () => { const [child] = children(s.view()); return child?.status === "running" && child.last; }, 60);
    process.kill(piOf(s), "SIGKILL");
    await until("stopped conversation", () => s.view().status === "stopped", 20);
    restartDaemon();
    const loaded = await until("row from the session file", () => { const now = s.view(); return children(now).length && now; }, 20);
    const ended = await allDone(s);
    s.keep({ loaded: children(loaded), ended: children(ended) });
    assert(open(children(loaded)[0]), `after the restart: ${JSON.stringify(children(loaded))}`);
    return `one row at work without pi and after a restart, then done: ${children(ended)[0].title}`;
  },

  /** A subagent that a person detaches from its call stays at work on it. Its message ends it, and so does the end of pi, which it runs in. */
  async detach(s) {
    needs("pi-subagents");
    const detached = async (seconds: number, at: number): Promise<View> => {
      s.send(`Call your subagent tool once, with async false: agent delegate, task 'Run the bash command sleep ${seconds}, then reply with only the word late.' If it is detached, do not wait for it and do not ask for its status. Then reply with only the word started.`);
      await until("subagent at its command", () => {
        const now = s.view();
        if (now.status === "idle" && foreground(now).length <= at) throw new NotRun("the model started no foreground subagent");
        return children(now)[at]?.last?.includes("sleep");
      }, 60);
      s.send("/subagents-detach");
      return s.idle(60);
    };
    const live = await detached(35, 0);
    restartDaemon();
    const resumed = await s.idle(30);
    const ended = await until("end of the first", () => { const now = s.view(); return children(now).length === 1 && !children(now).some(open) && now.status === "idle" && now; }, 90);
    const second = await detached(60, 1);
    process.kill(piOf(s), "SIGKILL");
    const gone = await until("stopped conversation", () => { const now = s.view(); return now.status === "stopped" && now; }, 20);
    s.keep({ live: children(live), resumed: children(resumed), ended: children(ended), second: children(second), gone: children(gone) });
    assert(foreground(live)[0].status === "done" && children(live)[0].status === "running", `after the detach: ${JSON.stringify(children(live))}`);
    assert(children(resumed)[0]?.status === "running", `after the restart: ${JSON.stringify(children(resumed))}`);
    assert(children(ended)[0].status === "done", `at its end: ${JSON.stringify(children(ended))}`);
    assert(children(second)[1]?.status === "running" && children(gone)[1]?.status === "lost", `with pi gone: ${JSON.stringify(children(gone))}`);
    return "at work on its ended call and over a restart, then done; a second one ended with pi";
  },

  /** An extension goes on reporting in ktrlr's own widget after its call has ended. One that it no longer reports has ended. */
  async later(s) {
    needsSteps();
    s.send("Call your send_helpers tool once. Then reply with only the word finished.");
    const live = await until("helpers at work after the turn", () => {
      const now = s.view();
      if (now.status === "idle" && !now.items.some((i) => i.tool?.name === "send_helpers")) throw new NotRun("the model did not call send_helpers");
      return now.status === "idle" && children(now).filter(open).length === 2 && now;
    });
    restartDaemon();
    const resumed = await s.idle(30);
    const ended = await until("end of both", () => { const now = s.view(); return !children(now).some(open) && now; }, 60);
    s.keep({ live: children(live), resumed: children(resumed), ended: children(ended) });
    oneRow(ended);
    assert(children(resumed).filter(open).length === 2, `after the restart: ${states(children(resumed))}`);
    assert(states(children(ended)) === "Look it up: done, Never said: lost", states(children(ended)));
    return "two at work after the turn and over a restart; one done, and one lost that the widget dropped";
  },

  /** Two foreground subagents of one call show while they run and as they ended. */
  async parallel(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 6, then reply with only the word one.", "Run the bash command sleep 6, then reply with only the word two."));
    let live: Child[] = [];
    const view = await until("end of the turn", () => {
      const now = s.view();
      if (children(now).filter(open).length === 2) live = children(now);
      return now.status === "idle" && now;
    }, 180);
    s.keep({ live });
    if (!foreground(view).length) throw new NotRun("the model started no foreground subagents");
    assert(live.length === 2, "the view never showed two children at work");
    assert(children(view).map((c) => `${c.title}: ${c.status}`).join(", ") === "First one: done, Second one: done", JSON.stringify(children(view)));
    return "two at work, then both done";
  },

  /** A Stop while two children run leaves none running. */
  async halfway(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 60, then reply with only the word one.", "Run the bash command sleep 60, then reply with only the word two."));
    await twoOpen(s, pairs);
    s.stop();
    const stopped = await s.idle(30);
    s.keep({ children: children(stopped) });
    assert(children(stopped).length === 2 && children(stopped).every((c) => c.status === "stopped"), JSON.stringify(children(stopped)));
    assert(/ready/i.test(await s.turn("Reply with only the word ready.")), "no turn after the stop");
    return "both stopped, and the next turn runs";
  },

  /** A child that runs out of time is a failed one. */
  async failure(s) {
    needs("pi-subagents");
    s.send(`Call your subagent tool once, with exactly these arguments: agent "delegate", async false, task "Run the bash command sleep 60, then reply with only the word one.", options {"timeoutMs": 8000}. Do not try again when it fails. Then reply with only the word finished.`);
    const view = await s.idle(180);
    s.keep({ children: children(view) });
    if (!foreground(view).length) throw new NotRun("the model started no foreground subagent");
    assert(children(view)[0]?.status === "failed", JSON.stringify(calls(view)));
    return `one child, failed: ${children(view)[0].error ?? "no reason given"}`;
  },

  /** Children at work when the daemon restarts go on, with the same clocks, and end as they would have. */
  async takeover(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 25, then reply with only the word one.", "Run the bash command sleep 25, then reply with only the word two."));
    const working = await until("two children at work", () => {
      const now = s.view();
      if (now.status === "idle") throw neverAtWork(now, pairs(now));
      return children(now).filter((c) => c.status === "running" && c.started_at).length === 2 && now;
    });
    restartDaemon();
    const resumed = await until("children after the restart", () => { const now = s.view(); return children(now).length === 2 && now; }, 30);
    const since = Math.min(...children(working).map((c) => c.started_at!));
    if (!children(resumed).every(open)) {
      const why = `after the restart: ${JSON.stringify(children(resumed))}`;
      throw Date.now() - since < 25_000 ? new Error(why) : new NotRun(`the children ended before the restart was over, ${why}`);
    }
    const ended = await s.idle(180);
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ working: children(working), resumed: children(resumed), ended: children(ended), after: children(after) });
    assert(ends(resumed) === ends(working), `before the restart ${ends(working)}, after it ${ends(resumed)}`);
    assert(children(ended).every((c) => c.status === "done"), JSON.stringify(children(ended)));
    assert(ends(after) === ends(ended), `before the second restart ${ends(ended)}, after it ${ends(after)}`);
    return "both went on over a restart, ended done, and kept their times over a second one";
  },

  /** Children that a Stop ended read the same after a restart. */
  async stopped(s) {
    needs("pi-subagents");
    s.send(PARALLEL("Run the bash command sleep 60, then reply with only the word one.", "Run the bash command sleep 60, then reply with only the word two."));
    await twoOpen(s, pairs);
    s.stop();
    const before = await s.idle(30);
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ before: children(before), after: children(after) });
    assert(children(before).length === 2 && children(before).every((c) => c.status === "stopped"), JSON.stringify(children(before)));
    assert(ends(after) === ends(before) && children(after).every((c) => !c.error), `before the restart ${ends(before)}, after it ${JSON.stringify(children(after))}`);
    return "both still stopped after the restart, with the same times";
  },

  /** The example of the docs page for extension authors, on a real pi: its children show at work, as they ended, after a Stop and after a restart. */
  async contract(s) {
    if (!extensions.includes("pi-extensions.md")) throw new NotRun("the lab is up without site/docs/guides/pi-extensions.md");
    const ask = (seconds: number) =>
      `Call your ask_helpers tool once, with exactly these two tasks: "Run the bash command sleep ${seconds}, then reply with only the word one." and "Run the bash command sleep ${seconds}, then reply with only the word two." Then reply with only the word finished.`;
    const ended = await twoAtWork(s, ask(6));
    const flags = ["- reply with only the word three", "@README.md is a file name. Do not read it. Reply with only the word four"];
    await s.turn(`Call your ask_helpers tool once, with tasks set to exactly this JSON list, every character of it: ${JSON.stringify(flags)}. Do not try again when it fails. Then reply with only the word finished.`);
    const odd = s.view().items.filter((i) => i.tool?.name === "ask_helpers").at(-1)!.tool!;
    s.keep({ odd });
    if (JSON.stringify(odd.input?.tasks) !== JSON.stringify(flags)) throw new NotRun(`the model changed the tasks: ${JSON.stringify(odd.input)}`);
    assert(odd.subagents?.length === 2 && odd.subagents.every((c) => c.status === "done") && /three/i.test(String(odd.output)) && /four/i.test(String(odd.output)), `tasks that start with - and @: ${JSON.stringify(odd)}`);
    const stopped = await twoAtWork(s, ask(60), () => s.stop());
    const before = s.view();
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ live: ended.live, ended: children(ended.view), odd, stopped: children(stopped.view), after: children(after) });
    assert(children(ended.view).length === 2 && children(ended.view).every((c) => c.status === "done" && c.title.startsWith("Run the bash command")), JSON.stringify(ended.view));
    assert(children(stopped.view).length === 2 && children(stopped.view).every((c) => c.status === "stopped" && !c.error), JSON.stringify(children(stopped.view)));
    assert(ends(after) === ends(before), `before the restart ${ends(before)}, after it ${ends(after)}`);
    return "two at work, then both done; tasks that start with - and @ answered; two stopped; all the same after a restart";
  },

  /** pi's own example extension: two in parallel at work and done, one that fails, and two that a Stop ends. */
  async example(s) {
    if (!extensions.includes("examples/extensions/subagent")) throw new NotRun("the lab is up without pi's examples/extensions/subagent");
    mkdirSync(join(lab!, "agent/agents"), { recursive: true });
    writeFileSync(join(lab!, "agent/agents/scout.md"), "---\nname: scout\ndescription: Does a small job\ntools: read, bash\n---\nDo the task.\n");
    const ask = (seconds: number) =>
      `Call your subagent tool once, with exactly these arguments: tasks [{"agent":"scout","task":"Run the bash command sleep ${seconds}, then reply with only the word one."},{"agent":"scout","task":"Run the bash command sleep ${seconds}, then reply with only the word two."}]. Then reply with only the word finished.`;
    const ended = await twoAtWork(s, ask(6));
    await s.turn('Call your subagent tool once, with exactly these arguments: agent "nobody", task "Say hi". Do not try again when it fails. Then reply with only the word finished.');
    const failed = children(s.view()).at(-1)!;
    const stopped = await twoAtWork(s, ask(60), () => s.stop());
    const before = s.view();
    restartDaemon();
    const after = await s.idle(30);
    s.keep({ live: ended.live, ended: children(ended.view), failed, stopped: children(stopped.view), after: children(after) });
    assert(children(ended.view).length === 2 && children(ended.view).every((c) => c.status === "done"), states(children(ended.view)));
    assert(failed.status === "failed" && failed.error?.startsWith('Unknown agent: "nobody"'), JSON.stringify(failed));
    assert(children(stopped.view).length === 2 && children(stopped.view).every((c) => c.status === "stopped"), states(children(stopped.view)));
    assert(ends(after) === ends(before), `before the restart ${ends(before)}, after it ${ends(after)}`);
    return `two at work, then both done; one failed: ${failed.error}; two stopped; all the same after a restart`;
  },

  /** A tool that calls nine others, one of which starts a subagent: each names its caller, live and after a restart. */
  async steps(s) {
    needsSteps();
    if (!extensions.includes("pi-extensions.md")) throw new NotRun("the lab is up without site/docs/guides/pi-extensions.md");
    await s.turn("Call your look_around tool once. Then reply with only the word finished.");
    const inside = (view: View) => {
      const caller = view.items.find((i) => i.tool?.name === "look_around")?.id;
      if (!caller) throw new NotRun("the model did not call look_around");
      return view.items.filter((i) => i.tool?.nested_in === caller).map((i) => i.tool!);
    };
    const live = s.view();
    restartDaemon();
    const after = await s.idle(30);
    s.keep();
    const words = (view: View) => inside(view).map((t) => `${t.name} ${t.kind ?? "-"} ${t.status} ${t.subagents?.map((c) => c.status) ?? ""}`.trim()).join(", ");
    const shell = Array(5).fill("bash shell done").join(", ");
    assert(words(live) === `ls glob done, find glob done, read read failed, ${shell}, ask_helpers agent done done`, `the view shows ${words(live)}`);
    assert(words(after) === words(live), `before the restart ${words(live)}, after it ${words(after)}`);
    return "nine calls under the one that made them, one with its subagent; the same after a restart";
  },

  /** A tool goes on calling others after a message was sent: its calls stay together under it, for a client that follows the events too. */
  async nestedlate(s) {
    needsSteps();
    let feed = s.view().items;
    const events = Bun.spawn([script, "ktrl", "events", "--topic", "sessions"], { stdout: "pipe", stderr: "ignore" });
    void (async () => {
      let rest = "";
      const decoder = new TextDecoder();
      for await (const chunk of events.stdout) {
        const lines = (rest + decoder.decode(chunk, { stream: true })).split("\n");
        rest = lines.pop()!;
        for (const { type, data } of lines.filter(Boolean).map((line) => JSON.parse(line).params ?? {})) {
          if (!data?.session || data.session.replace("local/", "") !== s.id.replace("local/", "")) continue;
          if (type === "conversation.changed" && data.items) feed = data.items;
          if (type !== "conversation.item") continue;
          const at = feed.findIndex((i) => i.id === data.item.id);
          feed = at < 0 ? [...feed, data.item] : feed.with(at, data.item);
        }
      }
    })();
    try {
      const nested = (items: Item[]) => items.filter((i) => i.tool?.nested_in);
      s.send("Call your keep_looking tool once. Then reply with only the word finished.");
      await until("calls of the tool", () => { const view = s.view(); if (view.status === "idle" && view.items.length > 1) throw new NotRun("the model did not call keep_looking"); return nested(view.items).length >= 2; });
      const early = nested(s.view().items).length;
      s.send("Also say the word mango.");
      const during = await until("calls after the message", () => { const view = s.view(); return nested(view.items).length >= early + 4 && view; }, 60);
      if (during.status !== "working") throw new NotRun("the tool ended before its later calls showed");
      const ended = await s.idle(120);
      await until("the same list from the events", () => feed.length === ended.items.length, 10);
      const followed = feed.map((i) => i.id);
      restartDaemon();
      const after = await s.idle(30);
      const loaded = await reopened(s);
      s.keep({ early, during: during.items, ended: ended.items, followed, after: after.items, loaded: loaded.items });
      const placed = (items: Item[]) => {
        const at = items.findIndex((i) => i.tool?.name === "keep_looking");
        const rows = items.slice(at + 1, at + 1 + nested(items).length);
        const message = items.findIndex((i) => i.kind === "user" && i.text?.includes("mango"));
        return rows.length > 0 && rows.every((i) => i.tool?.nested_in === items[at].id) && message > at + rows.length;
      };
      for (const [when, view] of Object.entries({ "while the tool ran": during, live: ended, "after a restart": after, "read back": loaded })) {
        assert(placed(view.items), `${when}: ${view.items.map((i) => `${i.kind} ${i.id}`).join(", ")}`);
      }
      assert(during.activity?.startsWith("Running"), `the live line said ${during.activity}`);
      assert(nested(ended.items).length === 15 && nested(loaded.items).length === 15, `${nested(ended.items).length} calls live, ${nested(loaded.items).length} read back`);
      assert(followed.join() === ended.items.map((i) => i.id).join(), `a client that follows the events has ${followed.join(", ")}`);
      return `${early} calls before the message and ${15 - early} after it, all under their caller: live, by the events, after a restart and read back`;
    } finally {
      // Not awaited: the ktrl that the script started holds the pipe until the lab goes down.
      events.kill();
    }
  },

  /** pi cannot reach the model at first: the live line counts its tries, and the turn ends without an error once it can. */
  async retry(s) {
    needsSteps();
    const offline = join(lab!, "agent/offline");
    writeFileSync(offline, "");
    try {
      s.send("Reply with only the word ready.");
      const first = await until("retry on the live line", () => { const view = s.view(); return (view.activity?.startsWith("Retrying") || view.status === "idle") && view; }, 60);
      assert(first.activity === "Retrying 1 of 3", `the live line says ${first.activity}, the error ${first.error}`);
    } finally {
      rmSync(offline);
    }
    const done = await s.idle();
    assert(s.log("out").includes('"type":"auto_retry_end","success":true'), "pi did not say that a retry worked");
    assert(!done.error && !done.activity && /ready/i.test(done.items.at(-1)?.text ?? ""), `after the retry: ${JSON.stringify(done)}`);
    return "Retrying 1 of 3, then the answer and no error";
  },

  /** A compaction is one divider, live, after a restart and when pi starts again on its session file. */
  async compact(s) {
    needsSteps();
    await s.turn("Write four sentences about rivers.");
    await s.turn("Write four sentences about lakes.");
    s.send("/squash");
    await oneDivider(s, await until("divider", () => dividers(s.view()).length > 0 && s.view(), 90));
    return "one divider with the summary, live, after a restart and from the session file";
  },

  /** An extension that appends a compaction itself: pi sends no compaction_end for it. */
  async appended(s) {
    needsSteps();
    await s.turn("/fold");
    await s.turn("Reply with only the word ready.");
    assert(s.log("out").includes('"type":"entry_appended"') && !s.log("out").includes('"type":"compaction_end"'), "pi did not append the extension's compaction by itself");
    await oneDivider(s, s.view());
    return "one divider for the extension's own compaction, live, after a restart and from the session file";
  },

  /** A background run that ends just before a Stop: the model still hears of it. */
  async notice(s) {
    needs("pi-subagents");
    // Two messages: pi-subagents tells the model to end its turn after an async launch, so one message for both can skip the command.
    await s.turn("Call your subagent tool once with async true: agent delegate, task 'Run the bash command sleep 20, then reply with only the word papaya.' Do not wait for it. Reply with only the word started.");
    s.send(BASH("sleep 90"));
    await s.tool("sleep 90");
    const widget = () => s.log("out").split("\n").filter((line) => line.includes('"widgetKey":"subagent-async"')).at(-1) ?? "";
    // pi-subagents clears its widget a few seconds after its last run ended. Without a widget the wait would end at once.
    if (!s.log("out").split("\n").some((line) => line.includes('"widgetKey":"subagent-async"') && line.includes('"widgetLines"'))) throw new NotRun("pi-subagents showed no widget for the background run");
    await until("end of the background run", () => !widget().includes('"widgetLines"'), 75).catch((error) => { throw new NotRun(error.message); });
    const running = s.view().items.some((i) => i.tool?.status === "running" && JSON.stringify(i.tool.input).includes("sleep 90"));
    if (!running || s.log("out").includes('"customType":"subagent-notify"')) throw new NotRun("the background run did not end while the command ran");
    s.stop();
    await s.idle(20);
    assert(!s.log("out").includes('"command":"clear_queue"'), "the stop cleared pi's queue though no message waited");
    await s.turn("Reply with only the word next.");
    await until("notice", () => /"customType":"subagent-notify".*papaya/.test(s.model().split("sleep 90").at(-1) ?? ""), 60);
    return "the notice reached the model after the stop";
  },

  /** pi outlives the daemon. A queue the person stopped waits over a restart, and one they did not stop goes on. */
  async restart(s) {
    const settled = () => s.log("out").split('"type":"agent_settled"').length;
    s.send(BASH("sleep 25"));
    await s.tool("sleep 25");
    s.queue("Reply with only the word mango.");
    s.stop();
    const stopped = await s.idle(20);
    assert(waiting(stopped) === "Reply with only the word mango.", `the stop left the queue ${JSON.stringify(stopped.queue)}`);
    const runs = settled();
    run("daemon", "stop");
    run("daemon", "start");
    await s.idle(30);
    // A daemon that starts the queue does so at once. The wait gives pi the time to answer it.
    await Bun.sleep(5000);
    const after = s.view();
    assert(after.status === "idle" && waiting(after) === "Reply with only the word mango.", `after the restart: ${after.status}, queue ${JSON.stringify(after.queue)}`);
    assert(!s.log("noted").includes("mango") && !s.model().includes("mango") && settled() === runs, "pi got something after the restart");
    s.send("Reply with only the word done.");
    await until("queued message after a new turn", () => s.model().includes("mango") && s.view().status === "idle" && !waiting(s.view()));
    assert(s.model().indexOf("the word done") < s.model().indexOf("mango"), "the queued message went before the new one");

    s.send(BASH("sleep 15"));
    await s.tool("sleep 15");
    s.queue("Reply with only the word papaya.");
    const before = settled();
    run("daemon", "stop");
    await until("end of the turn without a daemon", () => settled() > before);
    assert(!s.log("noted").includes("papaya"), "the message went out before the restart");
    run("daemon", "start");
    await until("queued message after the restart", () => s.model().includes("papaya") && s.view().status === "idle" && !waiting(s.view()));
    return "a stopped queue waited until the next turn, and one that was not stopped went on";
  },

  /** What an extension shows is in the view, stays across a restart of the daemon, and goes when the extension takes it away. */
  async screen(s) {
    needsSteps();
    s.send("/screen");
    const mine = (view: View) => JSON.stringify([view.extension_statuses?.find((t) => t.key === "lab")?.text, view.extension_widgets?.find((t) => t.key === "lab-list")?.text]);
    const all = JSON.stringify(["lab is up", "[x] read\n[ ] write"]);
    const live = await until("status and widget", () => { const view = s.view(); return view.status === "idle" && mine(view) === all && view; }, 20);
    assert(notices(live).includes("Warning: the lab says hello"), `the notices are ${JSON.stringify(notices(live))}`);
    assert(!live.extension_widgets!.some((t) => t.key === "ktrlr-subagents"), "a widget of data shows");
    restartDaemon();
    const after = await s.idle(30);
    assert(mine(after) === all, `after a restart: ${mine(after)}`);
    s.send("/blank");
    await until("an empty screen", () => mine(s.view()) === "[null,null]", 20);
    return "status, widget and notice, also after a restart, and gone when taken away";
  },

  /** Two dialogs at once: the editor's lines and the pick both reach the extension as they were given. */
  async form(s) {
    needsSteps();
    s.send("/form");
    await answer(s, "Which?", "B");
    await answer(s, "Edit the plan", "one\n\n  three\n");
    const got = `got ${JSON.stringify(["one\n\n  three\n", "B"])}`;
    await until("what the extension got", () => notices(s.view()).includes(got), 20);
    await s.idle(20);
    return got;
  },

  /** A dialog whose time passes closes by itself. pi gets no answer to it, and a late one is refused. */
  async expiry(s) {
    needsSteps();
    s.send("/brief");
    const { request } = await until("dialog", () => { const tool = dialog(s.view(), "Quick?"); return tool?.status === "asking" && tool; }, 20);
    await until("closed card", () => dialog(s.view(), "Quick?")?.status === "lost", 20);
    await until("what the extension got", () => notices(s.view()).includes("got null"), 20);
    const view = await s.idle(20);
    let refused = "";
    try { ktrl("conversation", "answer", s.id, request!, "--answers", '{"answer":["A"]}'); } catch (error) { refused = String(error); }
    assert(/waits on request/.test(refused), `a late answer: ${refused || "taken"}`);
    assert(!answered(s).length, `pi was sent ${answered(s).join(" ")}`);
    return `${dialog(view, "Quick?")!.output}`;
  },

  /** The agent goes to its terminal and back: one pi at a time, on the same conversation. */
  async terminal(s) {
    needsCore();
    await s.turn("Remember the word heliotrope. Reply with only the word ready.");
    const held = s.view().agent_session_id;
    ktrl("conversation", "switch", s.id, "terminal");
    const shown = await until("terminal of the agent", () => { const now = terminalsOf(s); return now.length > 0 && now; }, 20);
    await until("pi in the terminal", () => processesOf(s).length > 0, 20);
    assert(shown.length === 1, `the session has ${JSON.stringify(shown)}`);
    await Bun.sleep(3000);
    ktrl("conversation", "switch", s.id, "conversation");
    await until("end of the terminal", () => terminalsOf(s).length === 0, 20);
    const said = await s.turn("Which word did I ask you to remember? Reply with only that word.");
    const view = s.view();
    assert(/heliotrope/i.test(said), `the agent said ${JSON.stringify(said)}`);
    assert(held && view.agent_session_id === held, `the conversation was ${held} and is ${view.agent_session_id}`);
    return "one terminal, gone after the switch back, and the same conversation in both views";
  },

  /** An agent that is ended while it goes to its terminal leaves nothing that runs. Each round ends it a bit later, so that some of them come between the end of its process and the start of its terminal. */
  async endswitch(s) {
    needsCore();
    const ends: [string, string[], string[]][] = [
      ["close", ["conversation", "close", s.id, "--agent", "pi"], ["session", "open", s.id, "agent"]],
      ["stop", ["session", "stop", s.id], ["session", "start", s.id]],
    ];
    const left: string[] = [];
    let moved = 0;
    for (const [name, end, again] of ends) {
      for (let wait = 0; wait <= 450; wait += 30) {
        const moving = Bun.spawn([script, "ktrl", "conversation", "switch", s.id, "terminal", "--force"], { stdout: "ignore", stderr: "ignore" });
        await Bun.sleep(wait);
        ktrl(...end);
        if ((await moving.exited) === 0) moved += 1;
        const gone = await until("end of its processes", () => processesOf(s).length === 0, 5).catch(() => false);
        if (!gone) left.push(`${name} after ${wait} ms`);
        ktrl(...again);
        ktrl("conversation", "switch", s.id, "conversation", "--force");
        await until("pi in the view", () => s.view().status === "idle" && processesOf(s).length > 0, 30);
      }
    }
    assert(!left.length, `still running: ${left.join(", ")}`);
    assert(moved > 0, "no switch got to its terminal, so this proved nothing");
    return `16 closes and 16 stops at different moments of the switch, and nothing ran on; ${moved} switches got to their terminal`;
  },

  /** The daemon restarts while the core holds the start of a terminal, and the core starts it after that. An agent that was closed meanwhile does not run there, and one that was not is in one place. The core is stopped a bit later in each round, until that falls between the end of pi's process and the start of its terminal. */
  async laterestart(s) {
    needsCore();
    // The core has a process to find it by only once it runs a terminal.
    ktrl("conversation", "switch", s.id, "terminal", "--force");
    const core = await until("core of the lab", () => coreOfLab(), 20);
    const logged = (words: string) => readFileSync(join(lab!, "daemon.out"), "utf8").split("\n").filter((line) => line.includes(words)).length;
    const LATE_START = "core started a terminal";
    const background = (...args: string[]) => Bun.spawn([script, "ktrl", ...args], { stdout: "ignore", stderr: "ignore", detached: true });
    const toView = async () => {
      // An open beside an agent that runs would add a second one.
      if (!processesOf(s).length) ktrl("session", "open", s.id, "agent");
      ktrl("conversation", "switch", s.id, "conversation", "--force");
      await until("pi in the view", () => s.view().status === "idle" && processesOf(s).length > 0, 30);
    };
    /** Stops the core `wait` ms into a switch. "early": pi was still in the view. "late": the terminal was there already. "held": the core had the start and nobody got its answer, and the daemon restarted then. */
    const round = async (wait: number, close: boolean): Promise<"early" | "late" | "held"> => {
      const launched = logged('how="');
      const moving = background("conversation", "switch", s.id, "terminal", "--force");
      await Bun.sleep(wait);
      process.kill(core, "SIGSTOP");
      let held = false;
      try {
        await Bun.sleep(400);
        const inTerminal = ktrl("session", "show", s.id).agents[0].view === "terminal";
        held = inTerminal && logged('how="') === launched;
        if (!held) return inTerminal ? "late" : "early";
        const calls = close ? [moving, background("conversation", "close", s.id, "--agent", "pi")] : [moving];
        await Bun.sleep(700);
        // With their process groups, and first: a ktrl that loses its daemon starts another one.
        for (const call of calls) if (call.exitCode === null) process.kill(-call.pid, "SIGKILL");
        // A stop would wait for the core.
        await killDaemon();
        run("daemon", "start");
      } finally {
        process.kill(core, "SIGCONT");
        if (!held) await moving.exited;
      }
      return "held";
    };
    const seen: string[] = [];
    for (const close of [true, false]) {
      const before = logged(LATE_START);
      let [from, to, hit] = [0, 600, false];
      for (let tries = 0; tries < 40 && !hit; tries += 1) {
        await toView();
        const wait = Math.round((from + to) / 2);
        const when = await round(wait, close);
        hit = when === "held" && (await until("late terminal", () => logged(LATE_START) > before || processesOf(s).length > 0, 8).catch(() => false));
        if (when === "early") from = wait;
        if (when === "late") to = wait;
        // The moment moves from round to round.
        if (to - from < 4) [from, to] = [Math.max(0, from - 30), to + 30];
      }
      if (!hit) throw new NotRun(`no round stopped the core at the right moment (${close ? "closed" : "not closed"})`);
      await Bun.sleep(3000);
      const { agents, terminals } = ktrl("session", "show", s.id);
      const now = JSON.stringify({ agents: agents.map((a: { state: string; view: string }) => `${a.state} in ${a.view}`), terminals: terminals.length, processes: processesOf(s).length });
      seen.push(now);
      if (close) assert(agents.every((a: { state: string }) => a.state === "closed") && !terminals.length && !processesOf(s).length, `the closed agent: ${now}`);
      else assert(agents.length === 1 && agents[0].state === "running" && terminals.length === (agents[0].view === "terminal" ? 1 : 0), `the agent that nothing closed: ${now}`);
    }
    await toView();
    return `the core started both terminals after the restart; closed: ${seen[0]}; not closed: ${seen[1]}`;
  },

  /** Every extension the lab was started with loads, and none reports an error in a turn. */
  async extensions(s) {
    if (!extensions.trim()) throw new NotRun("the lab is up without extensions");
    await s.turn(BASH("echo hi"));
    const errors = [
      ...s.log("err").split("\n").filter((line) => /failed to load|error/i.test(line)),
      ...s.log("out").split("\n").filter((line) => line.startsWith('{"type":"extension_error"')),
    ];
    assert(!errors.length, errors.join("\n").slice(0, 1500));
    const commands = (s.view() as any).commands.map((c: { name: string }) => c.name);
    return `no error; commands: ${commands.join(" ")}`;
  },
};

const picked = process.argv.slice(2);
const unknown = picked.filter((name) => !(name in checks));
if (unknown.length) {
  console.error(`pi-lab: no check ${unknown.join(", ")}; there are: ${Object.keys(checks).join(", ")}`);
  process.exit(2);
}
let failed = 0;
for (const name of picked.length ? picked : Object.keys(checks)) {
  let session: Session | undefined;
  try {
    if (settings[name] && extensions.includes("pi-lab-steps.ts")) addSettings(settings[name]);
    configurePackage(name);
    session = new Session(name);
    await until("pi", () => session!.view().status === "idle", 30);
    const note = await checks[name](session);
    if (!["background", "workflow", "chain", "widgetless", "gone", "outlives", "outlivespaused", "beside", "besidequiet", "slash", "slashgone", "detach", "later", "showchild", "showforeground", "showdetached", "showfork", "showlater", "showlate", "showresumed", "stopchild", "stopworkflow", "stoprun", "stopbusy", "stopforeground", "subagents", "parallel", "halfway", "failure", "takeover", "stopped", "contract", "example", "steps", "nestedlate", "compact", "appended"].includes(name)) session.keep();
    console.log(`pass     ${name}: ${note}`);
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    if (error instanceof NotRun) console.log(`not run  ${name}: ${reason}`);
    else {
      failed++;
      console.log(`fail     ${name}: ${reason}`);
      try { session?.keep(reason); } catch {}
    }
  } finally {
    if (session) try { ktrl("session", "stop", session.id); } catch {}
  }
}
process.exit(failed ? 1 : 0);
