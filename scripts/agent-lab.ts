// Real claude or real codex through a start, a switch between the views and a daemon restart, behind this checkout's daemon and a real
// herdr-core: for what the stub agents in the tests cannot show.
//
//   mise run cargo build --locked -p ktrl
//   bun scripts/agent-lab.ts codex [--folder <git repo>] [check]...     all checks but handover, oldexited, lostsummary and skipcrash by default
//   bun scripts/agent-lab.ts claude --folder <git repo> [check]...
//   bun scripts/agent-lab.ts claude --folder <git repo> handover         needs both logins: one agent hands over to the other
//   bun scripts/agent-lab.ts claude --folder <git repo> oldexited        needs both logins: the old agent exits while no daemon runs
//   bun scripts/agent-lab.ts claude --folder <git repo> lostsummary      needs both logins: the new agent's terminal is not ready in time
//   bun scripts/agent-lab.ts claude|codex [--folder <git repo>] skipcrash  needs share.enabled's servers (the code server and relay); KTRLR_LAB_ROUNDS rounds, 3 by default
//   bun scripts/agent-lab.ts claude|codex clean                         ends what runs left that were killed hard (SIGKILL, a crash)
//
// By hand only: never part of mise run test or CI. It uses your login, and each prompt counts on your account (about fifteen short ones for all
// checks). The checks of one agent run one after the other. claude and codex can run at the same time, each in a lab of its own.
//
// A lab has its own ktrlr home, daemon, state folder and core session under /var/tmp/ktrlr-<id>/al, and an environment made from nothing, so
// your app, daemon and core are not touched. It ends with the checks, also on Ctrl-C. Its folder stays, for the logs.
// - codex gets a CODEX_HOME of its own with a link to your auth.json. Never a copy: codex trades a refresh token for a new one, so of two
//   copies one is logged out at the next refresh. codex 0.174 writes a refresh through the link, but one that replaces the link by a file
//   would have the same effect, so the lab does not start when a refresh is near.
// - claude keeps its login in the keychain and finds it only from your real home. It runs without your settings, hooks, plugins and MCP
//   servers, but it writes its own state and transcripts there, as each claude does. ktrlr marks the folder it works in as trusted in
//   ~/.claude.json, so --folder must name one that is trusted already: then ktrlr writes nothing. Take a repo made for this, since claude
//   reads the repo's own settings and an agent you run there yourself would count as one of the lab's.

import { type Subprocess } from "bun";
import { Database } from "bun:sqlite";
import { closeSync, existsSync, lstatSync, mkdirSync, openSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

type Item = { id: string; kind: string; text?: string; not_sent?: unknown };
type View = { status: string; mode?: string; error?: string; items: Item[]; agent_session_id?: string; models?: { value: string }[]; commands?: { insert: string }[] };
type Agent = { name: string; state: string; view: string };
type Shown = { agents: Agent[]; terminals: { address: string }[] };
type Answer = { ok: boolean; out: any; text: string };
type Process = { pid: number; parent: number; program: string };

const checkout = realpathSync(resolve(import.meta.dir, ".."));
const id = new Bun.CryptoHasher("sha1").update(checkout).digest("hex").slice(0, 8);
const args = process.argv.slice(2);
const agent = args.shift() as "claude" | "codex";
if (!["claude", "codex"].includes(agent)) stop("usage: bun scripts/agent-lab.ts claude|codex [--folder <git repo>] [check]... | clean");
const named = args[0] === "--folder" ? (args.splice(0, 2)[1] ?? stop("--folder needs a git repository")) : undefined;
const cleans = args[0] === "clean";

const labs = `/var/tmp/ktrlr-${id}/al`;
if (cleans && !args[1]) cleanLeftovers();
let run = cleans ? Number(args[1]) : 1;
while (!cleans && existsSync(join(labs, `${agent}${run}`))) run += 1;
const lab = join(labs, `${agent}${run}`);
/** Which process runs the lab, and in which folder its agents work. Gone once nothing of the lab runs. */
const record = join(lab, "run.json");
const session = `${agent.slice(0, 2)}-${id}`;
const home = process.env.HOME!;
const hc = join(home, ".local/share/ktrlr/bin/hc");
const ktrlPath = join(checkout, "target/debug/ktrl");
const codexHome = join(lab, "codex");
const commands = {
  claude: "DISABLE_AUTOUPDATER=1 claude --model sonnet --effort low --setting-sources project,local --strict-mcp-config",
  codex: `CODEX_HOME=${codexHome} codex --ask-for-approval never --sandbox read-only`,
};
const command = commands[agent];
/** These run codex too, in the lab of claude. */
const needsBoth = ["handover", "oldexited", "lostsummary"];
/** Runs only when named. */
const byName = [...needsBoth, "skipcrash"];
const usesCodex = agent === "codex" || args.some((name) => needsBoth.includes(name));

const env: Record<string, string> = {
  HOME: home,
  // The core's socket is in the state folder, and a socket's path must be short.
  XDG_STATE_HOME: join(lab, "s"),
  USER: process.env.USER ?? "",
  LANG: "en_US.UTF-8",
  TERM: "dumb",
  TMPDIR: join(lab, "tmp"),
  SHELL: "/bin/bash",
  PATH: [join(checkout, "target/debug"), join(home, ".local/bin"), "/opt/homebrew/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].join(":"),
  KTRLR_APP_HOME: join(lab, "ktrlr"),
  KTRLR_HC: hc,
  KTRLR_HC_SESSION: session,
  HC_SESSION: session,
  ...(usesCodex ? { CODEX_HOME: codexHome } : {}),
};

function stop(why: string): never {
  console.error(`agent-lab: ${why}`);
  process.exit(2);
}
class NotRun extends Error {}
function assert(ok: unknown, what: string): asserts ok {
  if (!ok) throw new Error(what);
}

function tryKtrl(...call: string[]): Answer {
  const done = Bun.spawnSync([ktrlPath, ...call], { env, cwd: lab, stderr: "pipe" });
  const text = done.stdout.toString() + done.stderr.toString();
  let out: unknown;
  try { out = JSON.parse(done.stdout.toString()); } catch {}
  return { ok: done.exitCode === 0, out, text: text.trim().slice(0, 600) };
}
function ktrl(...call: string[]): any {
  const { ok, out, text } = tryKtrl(...call);
  if (!ok) throw new Error(`ktrl ${call.slice(0, 3).join(" ")}: ${text}`);
  return out;
}
type Call = Bun.Subprocess<"ignore", "pipe", "pipe">;
const calls: Call[] = [];
/** A call that runs beside the script, in a process group of its own. */
function background(...call: string[]): Call {
  const started = Bun.spawn([ktrlPath, ...call], { env, cwd: lab, stdin: "ignore", stdout: "pipe", stderr: "pipe", detached: true });
  calls.push(started);
  return started;
}
async function answerOf(call: Call): Promise<{ ok: boolean; text: string }> {
  const [out, error] = await Promise.all([new Response(call.stdout).text(), new Response(call.stderr).text()]);
  return { ok: (await call.exited) === 0, text: (error || out).trim().replace(/\s+/g, " ").slice(0, 300) };
}

async function until<T>(what: string, find: () => T | undefined | false, seconds = 60): Promise<T> {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await Bun.sleep(200)) {
    const found = find();
    if (found) return found;
  }
  throw new Error(`no ${what} within ${seconds} s`);
}

const output = join(lab, "daemon.out");
const logged = (words: string) => readFileSync(output, "utf8").split("\n").filter((line) => line.includes(words)).length;
const socket = join(lab, "ktrlr/data/run/daemon.sock");
let daemon: Subprocess | undefined;
async function startDaemon() {
  const log = openSync(output, "a");
  // In a group of its own: Ctrl-C must not end it before `cleanUp` ended the agents, which outlive a daemon.
  daemon = Bun.spawn([ktrlPath, "daemon", "run"], { env, cwd: lab, stdin: "ignore", stdout: log, stderr: log, detached: true });
  closeSync(log);
  await until("daemon", () => existsSync(socket), 20);
}
async function stopDaemon(how: "stop" | "crash") {
  if (how === "crash") daemon!.kill("SIGKILL");
  else ktrl("daemon", "stop");
  await daemon!.exited;
  rmSync(socket, { force: true });
}

const ps = (columns: string) => Bun.spawnSync(["ps", "-axww", "-o", columns]).stdout.toString().split("\n");
/** The pid of the lab's own core, never of another one: the parent of the process that holds a socket in the lab's folder. */
function coreOfLab(): number | undefined {
  const holder = ps("ppid=,command=").find((line) => /^\s*\d+ \/.*\/herdr-core hold --socket /.test(line) && line.includes(` hold --socket ${join(lab, "s")}/`));
  const pid = Number(holder?.trim().split(" ")[0]);
  return pid > 1 ? pid : undefined;
}
/** Stops the core, until the answer is called. A core goes on after a minute by itself, also when this script is killed hard meanwhile. */
function freeze(core: number): () => void {
  const watchdog = Bun.spawn(["/bin/sh", "-c", `sleep 60; kill -CONT ${core}`], { stdio: ["ignore", "ignore", "ignore"], detached: true });
  watchdog.unref();
  process.kill(core, "SIGSTOP");
  return () => {
    process.kill(core, "SIGCONT");
    // Or it would end a later stop too early.
    try { process.kill(-watchdog.pid, "SIGKILL"); } catch {}
  };
}
/** The processes of `program` that `core` started, each without its own children of that name. */
function startedBy(core: number, program: string): number[] {
  const rows = ps("pid=,ppid=,comm=").flatMap((line) => {
    const [, at, parent, name] = line.match(/^\s*(\d+)\s+(\d+)\s+(.+)$/) ?? [];
    return at ? [{ pid: Number(at), parent: Number(parent), program: basename(name!) }] : [];
  });
  const parentOf = new Map(rows.map((row) => [row.pid, row.parent]));
  const under = (pid: number) => { for (let at = parentOf.get(pid); at && at > 1; at = parentOf.get(at)) if (at === core) return true; return false; };
  const mine = rows.filter((row) => row.program === program && under(row.pid));
  return mine.filter((row) => !mine.some((other) => other.pid === row.parent)).map((row) => row.pid);
}
/** Stops `pid` and what it started, as `freeze` does, and the children it starts while it is held. A launcher among them may be gone by the time the answer is called. */
function holdTree(pid: number): () => void {
  const held = new Set<number>();
  const hold = () => {
    const rows = ps("pid=,ppid=").map((line) => line.trim().split(/\s+/).map(Number));
    for (let grew = true; grew; ) {
      grew = false;
      for (const [at, parent] of rows) {
        if ((at === pid || held.has(parent!)) && !held.has(at!)) {
          try { process.kill(at!, "SIGSTOP"); held.add(at!); grew = true; } catch {}
        }
      }
    }
  };
  hold();
  const again = setInterval(hold, 100);
  const watchdog = Bun.spawn(["/bin/sh", "-c", `sleep 60; kill -CONT ${pid}; for child in $(pgrep -P ${pid}); do kill -CONT $child; done`], { stdio: ["ignore", "ignore", "ignore"], detached: true });
  watchdog.unref();
  return () => {
    clearInterval(again);
    for (const at of held) try { process.kill(at, "SIGCONT"); } catch {}
    try { process.kill(-watchdog.pid, "SIGKILL"); } catch {}
  };
}
/** Every process that works in the lab's repository: the agents, in either view, with what they started, and the shells of terminals. */
function processes(where = folder): Process[] {
  const inFolder = new Set<number>();
  let pid = 0;
  for (const line of Bun.spawnSync(["lsof", "-a", "-d", "cwd", "-Fpn"]).stdout.toString().split("\n")) {
    if (line.startsWith("p")) pid = Number(line.slice(1));
    else if (line === `n${where}`) inFolder.add(pid);
  }
  return ps("pid=,ppid=,comm=").flatMap((line) => {
    const [, at, parent, program] = line.match(/^\s*(\d+)\s+(\d+)\s+(.+)$/) ?? [];
    return inFolder.has(Number(at)) ? [{ pid: Number(at), parent: Number(parent), program: basename(program!) }] : [];
  });
}
/** The agents among them. One that an agent started itself is a part of it. */
function agents(programs: string[] = [agent]): number[] {
  const all = processes().filter((p) => programs.includes(p.program));
  return all.filter((p) => !all.some((other) => other.pid === p.parent)).map((p) => p.pid);
}
const nothingRuns = (seconds = 10) => until("end of every process", () => processes().length === 0, seconds).then(() => true, () => false);

const show = (s: string): Shown => { const { agents = [], terminals = [] } = ktrl("session", "show", s); return { agents, terminals }; };
const view = (s: string): View => ktrl("conversation", "show", s);
const said = (v: View, kind: string) => v.items.filter((i) => i.kind === kind && i.text && !i.not_sent).map((i) => i.text!.trim());
const state = (s: string) => {
  const { agents: rows, terminals } = show(s);
  return `${rows.map((a) => `${a.name} ${a.state} in ${a.view}`).join(", ")}; ${terminals.length} terminals; ${agents().length} agent processes`;
};
let opensIn = "";
async function openIn(where: "conversation" | "terminal") {
  if (opensIn === where) return;
  opensIn = where;
  writeFileSync(join(lab, "ktrlr/daemon.json"), JSON.stringify({ agents: { open_in: { claude: where, codex: where } }, rules: [{ pattern: "", terminals: [] }] }));
  // A running daemon reads the file again by itself, and nothing tells when it has.
  if (daemon) await Bun.sleep(2000);
}
let made = 0;
/** A session in the lab's repository. With `resume` its agent goes on with that conversation. */
function create(name: string, resume?: string): string {
  made += 1;
  const answer = ktrl("session", "create", "--path", folder, "--agent", command, "--wait", ...(resume ? ["--resume", resume] : []), `${name}-${made}`);
  return (answer.session ?? answer).id;
}
const inView = (s: string) => until("agent in the view", () => view(s).status === "idle" && agents().length > 0);
const inTerminal = (s: string) => until("agent in its terminal", () => show(s).terminals.length === 1 && agents().length > 0);
async function turn(s: string, text: string): Promise<View> {
  const before = said(view(s), "assistant").length;
  ktrl("conversation", "send", s, text);
  const after = await until("end of the turn", () => { const now = view(s); return now.status === "idle" && (now.error || said(now, "assistant").length > before) && now; }, 120);
  assert(!after.error, `the turn failed: ${after.error}`);
  return after;
}
/** One turn in the terminal. Its answer is read from the view after the switch back, so not here. */
function terminalTurn(s: string, text: string) {
  const answer = ktrl("session", "send", s, text, "--wait", "--timeout", "120");
  assert(!answer.timed_out, "the turn in the terminal did not end");
}
async function toView(s: string) {
  // An open beside an agent that runs would add a second one.
  if (!agents().length) ktrl("session", "open", s, "agent");
  ktrl("conversation", "switch", s, "conversation", "--force");
  await inView(s);
}
/** The words that started a terminal in the daemon's log, for each launch. */
const STARTED = 'how="';
const LATE = "core started a terminal";

/** The pid of the lab's core. It has a process to find it by only once it runs a terminal, so the agent goes to one. */
function coreWithTerminal(s: string): Promise<number> {
  ktrl("conversation", "switch", s, "terminal", "--force");
  return until("core of the lab", coreOfLab, 20);
}
/** A way an agent gets a terminal: what has to be there before, the call, and where the agent's program opens for it. */
type Start = { where: "conversation" | "terminal"; prepare: () => Promise<void>; call: () => string[] };
function starts(s: () => string): Record<"switch" | "start" | "open", Start> {
  return {
    switch: { where: "conversation", prepare: () => toView(s()), call: () => ["conversation", "switch", s(), "terminal", "--force"] },
    start: {
      where: "terminal",
      prepare: async () => {
        if (!agents().length) ktrl("session", "open", s(), "agent");
        tryKtrl("conversation", "switch", s(), "terminal", "--force");
        await inTerminal(s());
        ktrl("session", "stop", s());
        await nothingRuns();
      },
      call: () => ["session", "start", s()],
    },
    open: {
      where: "terminal",
      prepare: async () => {
        if (agents().length) tryKtrl("conversation", "close", s(), "--agent", agent);
        await nothingRuns();
      },
      call: () => ["session", "open", s(), "agent"],
    },
  };
}
/** Stops the core while the start of a terminal is under way: the daemon has the agent as running there, and the core has not started it. `whileHeld` runs, then the core goes on. The moment to stop the core at is searched for, a round at a time, and `window` keeps it for the next search. */
async function holdStart(core: number, s: () => string, start: Start, whileHeld: (call: Call) => Promise<void>, { window = { from: 0, to: 3000 }, late = true } = {}) {
  const before = logged(LATE);
  for (let tries = 0; tries < 40; tries += 1) {
    await start.prepare();
    const wait = Math.round((window.from + window.to) / 2);
    const launched = logged(STARTED);
    const call = background(...start.call());
    let [moved, held] = [false, false];
    await Bun.sleep(wait);
    const thaw = freeze(core);
    try {
      await Bun.sleep(400);
      const row = show(s()).agents[0]!;
      moved = row.view === "terminal" && row.state === "running";
      held = moved && logged(STARTED) === launched;
      if (held) await whileHeld(call);
    } finally {
      thaw();
    }
    if (held && (!late || (await until("late terminal", () => logged(LATE) > before, 10).then(() => true, () => false)))) {
      // Long enough for the daemon to end what it does not want.
      await Bun.sleep(4000);
      return;
    }
    if (!held) await call.exited;
    if (!moved) window.from = wait;
    else if (!held) window.to = wait;
    // The moment moves from round to round.
    if (window.to - window.from < 4) [window.from, window.to] = [Math.max(0, window.from - 60), window.to + 60];
  }
  throw new NotRun("no round stopped the core at the right moment");
}
type Program = keyof typeof commands;
const tops = () => agents(Object.keys(commands));
/** Runs `sql` on the lab daemon's session database. */
function onSessions(sql: string) {
  const db = new Database(join(lab, "ktrlr/data/sessions.db"), { readwrite: true });
  db.exec(`PRAGMA busy_timeout = 30000; ${sql}`);
  db.close();
}
type Cut = { old: string; next: string; oldClosed: boolean; running: number };
/** Has the session's agent hand over to `to` and kills the daemon once the new agent was started ("before") or the old one's row is closed ("after"). The rows then say on which side of the close it really was. */
async function crashInHandover(s: string, where: "terminal" | "conversation", to: Program, side: "before" | "after"): Promise<Cut> {
  const rows = new Database(join(lab, "ktrlr/data/sessions.db"), { readonly: true });
  const bare = s.replace(/^local\//, "");
  const runningIn = (db: Database) => {
    const read = db.query<{ name: string; state: string }, [string]>("SELECT name, state FROM session_agents WHERE session = ?");
    return () => read.all(bare).filter((row) => row.state === "running").map((row) => row.name);
  };
  const running = runningIn(rows);
  const [old] = running();
  assert(old, "no agent to hand over");
  const hosts = join(lab, "ktrlr/data/conversation-hosts");
  const started = () => logged(STARTED) + (existsSync(hosts) ? readdirSync(hosts).filter((dir) => existsSync(join(hosts, dir, "meta.json"))).length : 0);
  const before = started();
  // In the conversation the close comes right after the new agent's row and process, too fast for a poll. A trigger that counts for seconds holds that write, and the kill rolls it back.
  const slow = side === "before" && where === "conversation";
  if (slow) onSessions("CREATE TRIGGER lab_slow_close BEFORE UPDATE ON session_agents WHEN OLD.state = 'running' AND NEW.state = 'closed' BEGIN SELECT RAISE(ABORT, 'no count') WHERE (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000000) SELECT count(*) FROM n) = 0; END");
  const call = background("session", "switch", s, "--to", commands[to], "--how", "handoff");
  let next: string | undefined;
  try {
    // Without a pause: the old agent's row closes a few milliseconds after the new agent starts.
    for (const end = Date.now() + 120_000; ; ) {
      const now = running();
      next ??= now.find((name) => name !== old);
      if (next && (side === "after" ? !now.includes(old) : slow || started() > before)) break;
      if (Date.now() > end || call.exitCode !== null) throw new Error(`the handover to ${to} came to no such point: ${(await answerOf(call)).text}`);
      // The old agent writes its summary first, which takes seconds.
      if (!next) await Bun.sleep(1);
    }
    await stopDaemon("crash");
    // A kill in the middle of a commit leaves it in the WAL and not in the index that open connections go by. The next daemon opens the database anew and finds it, so this has to as well.
    rows.close();
    const anew = new Database(join(lab, "ktrlr/data/sessions.db"), { readwrite: true });
    const oldClosed = !runningIn(anew)().includes(old);
    anew.close();
    return { old, next: next!, oldClosed, running: tops().length };
  } finally {
    rows.close();
    if (slow) onSessions("DROP TRIGGER lab_slow_close");
    if (call.exitCode === null) call.kill();
    await call.exited;
  }
}
/** Where the summary of `from` is after the restart: it reached the new agent once, or it shows as not sent and is sent here, as a person would. */
async function arrived(s: string, where: "terminal" | "conversation", from: Program): Promise<string> {
  const isHandoff = (i: Item) => i.kind === "user" && !!i.text?.includes(`continues a conversation the person had with ${from}`);
  if (where === "conversation") {
    const found = await until("handoff in the conversation", () => { const items = view(s).items.filter(isHandoff); return items.length > 0 && items; }, 30);
    assert(found.length === 1, `the handoff is there ${found.length} times`);
    if (!found[0]!.not_sent) return "was sent";
    await turn(s, found[0]!.text!);
    // The not sent one, and the one that went out now. A third would be a second delivery.
    const now = view(s).items.filter(isHandoff);
    assert(now.length <= 2 && now.filter((i) => !i.not_sent).length === 1, `the handoff is there ${now.length} times after it was sent`);
    assert(tops().length === 1, `${tops().length} agents run after the handoff`);
    return "showed as not sent";
  }
  const kept = join(lab, "ktrlr/data/handoffs", s.replace(/^local\//, ""));
  await until("end of the wait for the terminal", () => existsSync(kept) && !readdirSync(kept).length, 60);
  // The agent shows as working a moment after it got the text.
  await Bun.sleep(3000);
  ktrl("session", "wait", s, "--until", "ready", "--timeout", "120");
  ktrl("conversation", "switch", s, "conversation");
  const found = await until("handoff in the conversation", () => { const now = view(s); return now.status === "idle" && now.items.some(isHandoff) && now.items.filter(isHandoff); }, 40);
  assert(found.length === 1 && !found[0]!.not_sent, `the terminal got the handoff ${found.length} times`);
  ktrl("conversation", "switch", s, "terminal");
  await until("agent in its terminal", () => show(s).terminals.length === 1 && tops().length === 1);
  return "reached the terminal";
}
const endCall = (end: string, s: string) => (end === "close" ? ["conversation", "close", s, "--agent", agent] : ["session", end, s, ...(end === "delete" ? ["--force"] : [])]);

const checks: Record<string, () => Promise<string>> = {
  /** A `!command` before a message: the agent knows its output, the view keeps one row and no mark line over a restart, and the terminal shows what the agent was sent. */
  async shell() {
    await openIn("conversation");
    const s = create("shell");
    await turn(s, "Reply with only the word ready. Use no tools.");
    ktrl("conversation", "shell", s, "echo shell-marker-6214; printf 'a\\n```\\nb\\n'");
    const rows = (v: View) => v.items.filter((i) => (i as any).tool?.name === "!");
    const marked = (v: View) => v.items.filter((i) => (i.text ?? "").includes("<!-- ktrlr"));
    await until("end of the run", () => rows(view(s)).some((i) => (i as any).tool.status !== "running"), 30);
    const answered = await turn(s, "Without running anything: what was the first line my last shell command printed? Reply with only that line.");
    assert(said(answered, "assistant").at(-1)!.includes("shell-marker-6214"), `the agent said ${JSON.stringify(said(answered, "assistant").at(-1))}`);
    for (const [when, v] of [["live", answered]] as const) assert(rows(v).length === 1 && !marked(v).length, `${when}: ${JSON.stringify(v.items.map((i) => [i.kind, i.text]))}`);
    await stopDaemon("stop");
    await startDaemon();
    const after = await until("the conversation after the restart", () => { const now = view(s); return now.status === "idle" && said(now, "assistant").length >= 2 && now; }, 30);
    assert(rows(after).length === 1 && !marked(after).length, `after the restart: ${JSON.stringify(after.items.map((i) => [i.kind, i.text ?? (i as any).tool?.status]))}`);
    ktrl("conversation", "switch", s, "terminal");
    await inTerminal(s);
    const screen: string = await until("the conversation in the terminal", () => { const { text } = ktrl("session", "read", s, "--lines", "400"); return text.includes("shell-marker") && text; }, 30).catch(() => ktrl("session", "read", s, "--lines", "400").text);
    const lines = screen.split("\n").filter((line: string) => /ktrlr|Ran `|shell-marker/.test(line)).map((line: string) => line.trim());
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return `known, one row and no mark line live and after a restart; the terminal shows: ${JSON.stringify(lines)}`;
  },

  /** No turn: what a terminal of the lab's core gets of the lab's environment. CODEX_HOME does not get there, so it is in codex's command, and codex must not work in your own ~/.codex. */
  async env() {
    const bare = ktrl("session", "create", "--path", folder, "--no-agent", "--terminal", "shell", "--wait", "probe");
    const probe = (bare.session ?? bare).id;
    ktrl("session", "open", probe, "probe", "--argv", "/bin/sh", "--argv=-c", "--argv", `echo "home=$HOME codex=$CODEX_HOME state=$XDG_STATE_HOME"; command -v ${agent}; ${agent} --version; sleep 30`);
    const text: string = await until("output of the probe", () => { const { text } = ktrl("session", "read", probe, "--terminal", "probe"); return /\d+\.\d+\.\d+/.test(text) && text; }, 20);
    ktrl("session", "delete", probe, "--force");
    const told = text.trim().split("\n").filter(Boolean).join(" | ");
    if (agent !== "codex") return told;
    await openIn("terminal");
    await Bun.sleep(2000);
    const s = create("env");
    await inTerminal(s);
    const files = await until("files of codex", () => {
      const open = Bun.spawnSync(["lsof", "-p", agents().join(","), "-Fn"]).stdout.toString().split("\n").filter((line) => line.startsWith("n/")).map((line) => line.slice(1));
      return open.some((file) => file.startsWith(`${realpathSync(codexHome)}/`)) && open;
    }, 20);
    const own = files.filter((file) => file.startsWith(join(home, ".codex/")));
    ktrl("session", "delete", s, "--force");
    assert(!own.length, `codex in the terminal opened ${own.join(", ")}`);
    return `${told} | codex in a terminal works in the lab's CODEX_HOME`;
  },

  /** The agent goes to its terminal and back, with a turn in each place: one process at a time, on the same conversation. */
  async switch() {
    await openIn("conversation");
    const s = create("switch");
    await turn(s, "Remember the number 4127. Reply with only the word ready. Use no tools.");
    const held = view(s).agent_session_id;
    const [first] = agents();
    ktrl("conversation", "switch", s, "terminal");
    await inTerminal(s);
    assert(agents().length === 1 && agents()[0] !== first, `in the terminal: ${state(s)}`);
    terminalTurn(s, "Remember the word birch too. Reply with only the word noted. Use no tools.");
    ktrl("conversation", "switch", s, "conversation");
    await until("end of the terminal", () => show(s).terminals.length === 0, 20);
    const end = await turn(s, "Reply with only the number and the word I asked you to remember. Use no tools.");
    const answers = said(end, "assistant");
    assert(said(end, "user").length === 3 && answers.length === 3 && /noted/i.test(answers[1]!) && answers[2]!.includes("4127") && /birch/i.test(answers[2]!), `the conversation holds ${JSON.stringify(end.items.map((i) => [i.kind, i.text]))}`);
    assert(held && end.agent_session_id === held, `the conversation was ${held} and is ${end.agent_session_id}`);
    assert(agents().length === 1 && show(s).agents.length === 1, `back in the view: ${state(s)}`);
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return "three turns in one conversation, one process at a time";
  },

  /** An agent that is closed, stopped or deleted while it switches or starts stays closed and leaves no process. Each round ends it a bit later. */
  async ends() {
    await openIn("conversation");
    let s = create("ends");
    const conversation = (await turn(s, "Reply with only the word ready. Use no tools.")).agent_session_id!;
    const failed: string[] = [];
    const seen: string[] = [];
    for (const [phase, { where, prepare, call }] of Object.entries(starts(() => s))) {
      await openIn(where);
      for (const end of ["close", "stop", "delete"]) {
        let [ended, cut] = [0, 0];
        for (const wait of [0, 40, 80, 120, 160, 200, 260, 320, 400, 500, 700, 1000]) {
          await prepare();
          const starting = background(...call());
          await Bun.sleep(wait);
          const answer = tryKtrl(...endCall(end, s));
          const started = (await starting.exited) === 0;
          const round = `${end} ${wait} ms into ${phase}`;
          if (answer.ok) {
            ended += 1;
            if (!started) cut += 1;
            const gone = await nothingRuns();
            // What core starts late comes after the calls are over.
            await Bun.sleep(1000);
            if (!gone || processes().length) failed.push(`${round}: ${JSON.stringify(processes())}`);
            else if (end === "close" && show(s).agents.some((a) => a.state === "running")) failed.push(`${round}: ${state(s)}`);
          } else if (!/not active|conflict|closed|no agent/i.test(answer.text)) failed.push(`${round}: ${answer.text}`);
          if (end === "delete" && answer.ok) s = create("ends", conversation);
          else if (end === "stop" && answer.ok) ktrl("session", "start", s);
        }
        seen.push(`${phase}/${end}: ${ended} ended, ${cut} of them cut the start off`);
        if (!ended) failed.push(`${phase}/${end}: no end was accepted`);
      }
    }
    tryKtrl("session", "delete", s, "--force");
    assert(!failed.length, failed.join("\n         "));
    return seen.join("; ");
  },

  /** The same ends while the core holds the start, which the rounds of `ends` seldom hit. Each has to be accepted: the daemon has the agent as running. */
  async heldends() {
    await openIn("conversation");
    let s = create("held");
    const conversation = (await turn(s, "Reply with only the word ready. Use no tools.")).agent_session_id!;
    const core = await coreWithTerminal(s);
    const failed: string[] = [];
    const seen: string[] = [];
    for (const [phase, start] of Object.entries(starts(() => s))) {
      await openIn(start.where);
      const window = { from: 0, to: 3000 };
      for (const end of ["close", "stop", "delete"]) {
        const before = logged(LATE);
        let [starting, ending]: Call[] = [];
        const hold = async (call: Call) => {
          starting = call;
          ending = background(...endCall(end, s));
          await Bun.sleep(1500);
        };
        await holdStart(core, () => s, start, hold, { window, late: false });
        const [started, ended] = [await answerOf(starting!), await answerOf(ending!)];
        const left = processes().length;
        const now = end === "delete" && ended.ok ? "" : `${state(s)}; `;
        const line = `${end} during ${phase}: ${ended.ok ? "ended" : `refused (${ended.text})`}, the start ${started.ok ? "succeeded" : `failed (${started.text})`}, ${logged(LATE) - before} late terminals ended; then ${now}${left} processes`;
        seen.push(line);
        const back = !(end === "delete" && ended.ok) && show(s).agents.some((a) => a.state === "running");
        if (!ended.ok || left || back) failed.push(line);
        if (end === "delete" || !ended.ok) {
          tryKtrl("session", "delete", s, "--force");
          await nothingRuns();
          s = create("held", conversation);
        }
      }
    }
    tryKtrl("session", "delete", s, "--force");
    assert(!failed.length, failed.join("\n         "));
    return seen.join("\n         ");
  },

  /** The daemon crashes while the core holds the start of a terminal, and the core starts it after that. A closed agent does not run there, and one that nothing closed is in one place. */
  async laterestart() {
    await openIn("conversation");
    const s = create("late");
    await turn(s, "Reply with only the word ready. Use no tools.");
    const core = await coreWithTerminal(s);
    const seen: string[] = [];
    for (const close of [true, false]) {
      await holdStart(core, () => s, starts(() => s).switch, async (moving) => {
        const calls = close ? [moving, background("conversation", "close", s, "--agent", agent)] : [moving];
        await Bun.sleep(700);
        // First: a ktrl that loses its daemon starts another one.
        for (const call of calls) if (call.exitCode === null) process.kill(-call.pid, "SIGKILL");
        await stopDaemon("crash");
        await startDaemon();
      });
      const { agents: rows, terminals } = show(s);
      const now = state(s);
      seen.push(now);
      if (close) assert(rows.every((a) => a.state === "closed") && !terminals.length && (await nothingRuns()), `the closed agent: ${now}`);
      else assert(rows.length === 1 && rows[0]!.state === "running" && rows[0]!.view === "terminal" && terminals.length === 1 && agents().length === 1, `the agent that nothing closed: ${now}`);
    }
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return `closed: ${seen[0]}; not closed: ${seen[1]}`;
  },

  /** The core holds the start of a terminal until the daemon gives up, and starts it after that. The late terminal ends, and the agent goes on in its conversation, which says why. */
  async failedstart() {
    await openIn("conversation");
    const s = create("failed");
    await turn(s, "Remember the number 512. Reply with only the word ready. Use no tools.");
    const core = await coreWithTerminal(s);
    let error: string | undefined;
    await holdStart(core, () => s, starts(() => s).switch, async (moving) => {
      const code = await until("end of the switch", () => moving.exitCode !== null && [moving.exitCode], 60);
      assert(code[0] !== 0, "the switch succeeded with a core that did not answer");
      error = view(s).error;
    });
    const { agents: rows, terminals } = show(s);
    assert(rows.length === 1 && rows[0]!.view === "conversation" && rows[0]!.state === "running" && !terminals.length, `after the failure: ${state(s)}`);
    assert(error, "the conversation does not say why");
    const end = await turn(s, "Reply with only the number I asked you to remember. Use no tools.");
    assert(said(end, "assistant").at(-1)!.includes("512"), `the agent said ${JSON.stringify(said(end, "assistant").at(-1))}`);
    assert(agents().length === 1, `after the next turn: ${state(s)}`);
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return `the late terminal ended, the view said ${JSON.stringify(error)}, and the conversation went on`;
  },

  /** One agent hands over to the other with a summary, and the daemon crashes in the middle: once before the old agent's row is closed, once after. One agent runs then, and the summary is with the new one or shows as not sent. From claude to codex and back, in both views, in one session each. */
  async handover() {
    if (agent !== "claude") throw new NotRun("run it with claude: it needs the folder that claude trusts, and runs codex too");
    const seen: string[] = [];
    for (const where of ["terminal", "conversation"] as const) {
      await openIn(where);
      const s = create("handover");
      const settled = () => until("agent that is ready", () => ktrl("session", "wait", s, "--until", "ready", "--timeout", "0").timed_out === false && tops().length === 1, 60);
      if (where === "terminal") {
        await inTerminal(s);
        terminalTurn(s, "Remember the number 4127. Reply with only the word ready. Use no tools.");
      } else await turn(s, "Remember the number 4127. Reply with only the word ready. Use no tools.");
      let from: Program = "claude";
      for (const to of ["codex", "claude"] as const) {
        for (const side of ["before", "after"] as const) {
          let cut: Cut | undefined;
          for (let tries = 0; !cut && tries < 4; tries += 1) {
            await settled();
            const found = await crashInHandover(s, where, to, side);
            await startDaemon();
            const stays = found.oldClosed ? found.next : found.old;
            const program = found.oldClosed ? to : from;
            // The conversation starts the new agent's process with its first message, so a crash can come before that. `arrived` sends one then.
            const mayWait = where === "conversation" && found.oldClosed;
            const runs = () => (tops().length === 1 && agents([program]).length === 1) || (mayWait && !tops().length);
            const one = () => {
              const rows = show(s).agents.filter((a) => a.state === "running");
              return rows.length === 1 && rows[0]!.name === stays && rows[0]!.view === where && runs() && show(s).terminals.length === (where === "terminal" ? 1 : 0);
            };
            await until("one agent", one, 30).catch(() => { throw new Error(`${where}, ${from} to ${to}, ${JSON.stringify(found)}: ${state(s)}; processes ${JSON.stringify(processes())}`); });
            // A second one must not come late either.
            await Bun.sleep(3000);
            assert(one(), `${where}, ${from} to ${to}, a moment later: ${state(s)}; processes ${JSON.stringify(processes())}`);
            let handoff = "";
            if (found.oldClosed) {
              handoff = await arrived(s, where, from);
              from = to;
            }
            console.log(`  ${seen.length + 1}. ${JSON.stringify(found)} in the ${where}`);
            seen.push(`${where}, to ${to}, crash ${found.oldClosed ? "after" : "before"} the close with ${found.running} agent processes: ${stays} runs${handoff && `, the handoff ${handoff}`}`);
            if (found.oldClosed === (side === "after")) cut = found;
            // The switch got further than wanted, so there is no way back to the other side in this direction.
            else if (found.oldClosed) throw new NotRun(`${where}, to ${to}: the crash came after the close, not before it\n         ${seen.join("\n         ")}`);
          }
          if (!cut) throw new NotRun(`${where}, to ${to}: no crash came ${side} the close`);
        }
      }
      if (where === "terminal") await toView(s);
      const end = await turn(s, "Reply with only the number the person asked to remember. Use no tools.");
      assert(said(end, "assistant").at(-1)!.includes("4127"), `after two handovers the agent said ${JSON.stringify(said(end, "assistant").at(-1))}`);
      ktrl("session", "delete", s, "--force");
      assert(await nothingRuns(), `after the delete: ${JSON.stringify(processes())}`);
    }
    return seen.join("\n         ");
  },

  /** A crash cuts off a handover, and claude exits by itself before the next daemon: with its terminal, as in a chat, and with the shell of its terminal left open. */
  async oldexited() {
    if (agent !== "claude") throw new NotRun("run it with claude: it needs the folder that claude trusts, and runs codex too");
    const seen: string[] = [];
    await openIn("terminal");
    for (const shellStays of [false, true]) {
      const s = create("oldexited");
      await inTerminal(s);
      terminalTurn(s, "Reply with only the word ready. Use no tools.");
      const address = show(s).terminals[0]!.address.replace(/^local\//, "");
      const cut = await crashInHandover(s, "terminal", "codex", "before");
      if (cut.oldClosed) throw new NotRun("the crash came after the close, not before it");
      const type = (text: string) => { const sent = Bun.spawnSync([hc, "send", address, text], { env, cwd: lab, stderr: "pipe" }); assert(sent.exitCode === 0, `hc send: ${sent.stderr}`); };
      const live = () => JSON.parse(Bun.spawnSync([hc, "ls", "--json"], { env, cwd: lab }).stdout.toString());
      type("/exit");
      await until("exit of claude", () => agents(["claude"]).length === 0, 30);
      if (!shellStays) {
        if (JSON.stringify(live()).includes(`"${address}"`)) type("exit");
        await until("end of the old terminal", () => !JSON.stringify(live()).includes(`"${address}"`), 30);
      }
      assert(agents(["codex"]).length === 1, `codex does not run before the restart: ${JSON.stringify(processes())}`);
      await startDaemon();
      const stays = shellStays ? cut.old : cut.next;
      const one = () => {
        const { agents: rows, terminals } = show(s);
        const running = rows.filter((a) => a.state === "running");
        return running.length === 1 && running[0]!.name === stays && terminals.length === 1 && agents(["codex"]).length === (shellStays ? 0 : 1);
      };
      await until("one agent", one, 30).catch(() => { throw new Error(`shell ${shellStays ? "stays" : "gone"}, ${JSON.stringify(cut)}: ${state(s)}; processes ${JSON.stringify(processes())}`); });
      // A late end of the one that stays would show here.
      await Bun.sleep(3000);
      assert(one(), `a moment later: ${state(s)}; processes ${JSON.stringify(processes())}`);
      if (!shellStays) terminalTurn(s, "Reply with only the word ready. Use no tools.");
      seen.push(`the old terminal ${shellStays ? "is a shell" : "ended"}: ${stays} stays, ${agents(["codex"]).length} codex runs`);
      ktrl("session", "delete", s, "--force");
      assert(await nothingRuns(), `after the delete: ${JSON.stringify(processes())}`);
    }
    return seen.join("; ");
  },

  /** An agent in its terminal hands over with a summary it wrote itself, while it still has its conversation open (t-4enqyp7r). The new agent is a stub, so this needs one login. */
  async summary() {
    await openIn("conversation");
    const s = create("summary");
    await turn(s, "Remember the number 4127. Reply with only the word ready. Use no tools.");
    ktrl("conversation", "switch", s, "terminal");
    await inTerminal(s);
    terminalTurn(s, "Remember the word birch too. Reply with only the word noted. Use no tools.");
    const stub = join(lab, "pi");
    writeFileSync(stub, "#!/bin/sh\nexec cat\n", { mode: 0o755 });
    const store = agent === "codex" ? join(codexHome, "sessions") : join(home, ".claude/projects", folder.replace(/[^A-Za-z0-9]/g, "-"));
    const transcripts = () => new Map([...new Bun.Glob("**/*.jsonl").scanSync(store)].map((path) => [path, readFileSync(join(store, path), "utf8")]));
    const before = transcripts();
    assert(before.size > 0, `no transcript in ${store}`);
    const answer = ktrl("session", "switch", s, "--to", stub, "--how", "handoff");
    assert(answer.summary === "agent", `the new agent got the ${answer.summary}: ${answer.fallback}`);
    const after = transcripts();
    // The old agent may add lines of its own as it ends, but never the prompt of the summary run.
    const untouched = ([path, text]: [string, string]) => after.get(path)?.startsWith(text) && !after.get(path)!.slice(text.length).includes("Write a handoff note");
    assert(after.size === before.size && [...before].every(untouched), `the summary run changed what ${agent} keeps: ${[...after.keys()].join(", ")}`);
    // The stub never shows as ready, so the daemon still keeps the message for it.
    const kept = join(lab, "ktrlr/data/handoffs", s.replace(/^local\//, ""));
    const message: string = JSON.parse(readFileSync(join(kept, readdirSync(kept)[0]!), "utf8")).text;
    assert(message.includes(`${agent}'s own summary`) && message.includes("4127") && /birch/i.test(message), `the handoff is ${JSON.stringify(message)}`);
    ktrl("session", "delete", s, "--force");
    assert(await nothingRuns(), `after the delete: ${JSON.stringify(processes())}`);
    return `${agent} wrote the summary, with the turn of the view and the one of the terminal`;
  },

  /** An agent closed in the conversation view and opened again runs there, on the same conversation, also when the daemon restarted in between (t-olfcvdqj). */
  async reopen() {
    await openIn("conversation");
    const s = create("reopen");
    const held = (await turn(s, "Remember the number 5813. Reply with only the word ready. Use no tools.")).agent_session_id;
    const seen: string[] = [];
    for (const restart of [false, true]) {
      ktrl("conversation", "close", s, "--agent", agent);
      assert(await nothingRuns(), `after the close: ${JSON.stringify(processes())}`);
      if (restart) {
        await stopDaemon("stop");
        await startDaemon();
      }
      ktrl("session", "open", s, "agent");
      const rows = show(s).agents;
      assert(rows.length === 1 && rows[0]!.state === "running" && rows[0]!.view === "conversation", `restart ${restart}, after the open: ${state(s)}`);
      const end = await turn(s, "Reply with only the number I asked you to remember. Use no tools.");
      assert(said(end, "assistant").at(-1)!.includes("5813"), `restart ${restart}: ${JSON.stringify(said(end, "assistant"))}`);
      assert(end.agent_session_id === held && agents().length === 1 && show(s).terminals.length === 0, `restart ${restart}: ${end.agent_session_id} of ${held}, ${state(s)}`);
      seen.push(`${restart ? "after a restart" : "live"}: ${rows[0]!.view}, answered ${said(end, "assistant").at(-1)}`);
    }
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return seen.join("; ");
  },

  /** codex lists its models and skills before the first message: also after a restart, and after a look at the terminal. A chat that got no message leaves nothing behind. A skill that a message names reaches codex as one. */
  async early() {
    if (agent !== "codex") throw new NotRun("it is about codex");
    const word = "marzipan";
    const skill = join(codexHome, "skills/lab-word");
    mkdirSync(skill, { recursive: true });
    writeFileSync(join(skill, "SKILL.md"), `---\nname: lab-word\ndescription: Says the word of the lab.\n---\n\nThe word of the lab is ${word}. Reply with only that word. Use no tools.\n`);
    const threads = () => [...new Bun.Glob("sessions/**/*.jsonl").scanSync(codexHome)].length;
    const lists = async (s: string) => {
      const ready = (now: View) => now.status === "idle" && !!now.models?.length && !!now.commands?.some((c) => c.insert === "$lab-word");
      await until("models and skills", () => ready(view(s)), 30).catch(() => {});
      const now = view(s);
      assert(ready(now), `before the first message: ${now.status}, ${now.models?.length ?? 0} models, ${now.commands?.length ?? 0} commands, error ${now.error}`);
      return now;
    };
    await openIn("conversation");
    const before = threads();
    const s = create("early");
    const { models, commands, items, error } = await lists(s);
    assert(!items.length && !error, `before the first message: ${JSON.stringify({ items, error })}`);
    const [first] = agents();
    await stopDaemon("stop");
    await startDaemon();
    await lists(s);
    assert(agents().length === 1 && agents()[0] === first, `after the restart: ${state(s)}`);
    ktrl("conversation", "switch", s, "terminal");
    await inTerminal(s);
    assert(agents().length === 1 && agents()[0] !== first, `in the terminal: ${state(s)}`);
    ktrl("conversation", "switch", s, "conversation");
    await lists(s);
    assert(agents().length === 1, `back in the view: ${state(s)}`);
    ktrl("conversation", "close", s, "--agent", agent);
    assert(await nothingRuns(), `after the close: ${JSON.stringify(processes())}`);
    assert(threads() === before, `an unused chat left ${threads() - before} threads in codex's history`);
    await toView(s);
    await lists(s);
    const end = await turn(s, "$lab-word");
    assert(said(end, "assistant").at(-1)!.toLowerCase().includes(word), `codex answered ${JSON.stringify(said(end, "assistant"))}`);
    const notes = [...new Bun.Glob("ktrlr/data/conversation-hosts/*/noted").scanSync(lab)].map((path) => readFileSync(join(lab, path), "utf8")).join("");
    const sent = notes.split("\n").filter(Boolean).map((line) => JSON.parse(line).sent).filter((record) => record?.method === "turn/start");
    assert(sent.at(-1)?.params.input.some((i: { type: string; name?: string }) => i.type === "skill" && i.name === "lab-word"), `the message went out as ${JSON.stringify(sent.at(-1)?.params.input)}`);
    ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return `${models!.length} models (${models!.map((m) => m.value).join(", ")}) and ${commands!.length} commands before the first message, and a skill arrived as one`;
  },

  /** The daemon stops and starts with one agent in a terminal and one in the conversation. Both keep their process and answer. */
  async restart() {
    await openIn("conversation");
    const inTerm = create("term");
    await turn(inTerm, "Remember the number 7300. Reply with only the word ready. Use no tools.");
    ktrl("conversation", "switch", inTerm, "terminal");
    await inTerminal(inTerm);
    const inConv = create("conv");
    await turn(inConv, "Remember the number 9100. Reply with only the word ready. Use no tools.");
    const before = agents().sort();
    assert(before.length === 2, `before the restart: ${before.length} agent processes`);
    await stopDaemon("stop");
    await startDaemon();
    await until("both agents after the restart", () => show(inTerm).terminals.length === 1 && view(inConv).status === "idle", 30);
    const after = agents().sort();
    terminalTurn(inTerm, "Reply with only the number I asked you to remember. Use no tools.");
    const end = await turn(inConv, "Reply with only the number I asked you to remember. Use no tools.");
    assert(said(end, "assistant").at(-1)!.includes("9100"), `in the conversation: ${JSON.stringify(said(end, "assistant"))}`);
    ktrl("conversation", "switch", inTerm, "conversation");
    const moved = await until("the terminal's turn in the view", () => { const now = view(inTerm); return said(now, "assistant").length >= 2 && now; }, 30);
    assert(said(moved, "assistant").at(-1)!.includes("7300"), `in the terminal: ${JSON.stringify(said(moved, "assistant"))}`);
    assert(JSON.stringify(after) === JSON.stringify(before), `the agent processes were ${before} and are ${after}`);
    for (const s of [inTerm, inConv]) ktrl("session", "stop", s);
    assert(await nothingRuns(), `after the stop: ${JSON.stringify(processes())}`);
    return "both kept their process and their conversation";
  },
  /** The new agent's terminal is not ready in time after a handover, from claude to codex and back: its process is held before it draws. The summary waits in its conversation as not sent, with a notification, nothing is typed, and the person sends it from the conversation view. */
  async lostsummary() {
    if (agent !== "claude") throw new NotRun("run it with claude: it needs the folder that claude trusts, and runs codex too");
    await openIn("terminal");
    const s = create("lostsummary");
    await inTerminal(s);
    terminalTurn(s, "Remember the number 4127. Reply with only the word ready. Use no tools.");
    const seen: string[] = [];
    let from: Program = "claude";
    for (const to of ["codex", "claude"] as const) {
      await until("agent that is ready", () => ktrl("session", "wait", s, "--until", "ready", "--timeout", "0").timed_out === false && tops().length === 1, 60);
      const isHandoff = (i: Item) => i.kind === "user" && !!i.text?.includes(`continues a conversation the person had with ${from}`);
      const core = await until("core of the lab", coreOfLab, 20);
      const before = startedBy(core, to);
      const call = background("session", "switch", s, "--to", commands[to], "--how", "handoff");
      // A tight poll with ps, as lsof is too slow: the agent must not get to draw its prompt, or core would see it ready.
      let pid: number | undefined;
      for (const end = Date.now() + 120_000; !pid; await Bun.sleep(5)) {
        pid = startedBy(core, to).find((p) => !before.includes(p));
        if (Date.now() > end) throw new Error(`${to} did not start: ${call.exitCode === null ? "the switch still runs" : (await answerOf(call)).text}`);
      }
      const go = holdTree(pid);
      let reason = "";
      try {
        const answer = await answerOf(call);
        assert(answer.ok, `the switch to ${to} failed: ${answer.text}`);
        const unsent = await until("the summary as not sent", () => view(s).items.find((i) => isHandoff(i) && i.not_sent), 60);
        reason = (unsent.not_sent as { reason: string }).reason;
        assert(reason.includes("not ready"), `the reason is ${JSON.stringify(reason)}`);
        const notes: { title: string; body?: string }[] = ktrl("notification", "list").notifications;
        const told = notes.filter((n) => n.title.startsWith("The summary did not reach ") && n.body?.includes("not ready"));
        assert(told.length === seen.length + 1, `the notifications are ${JSON.stringify(notes.map((n) => n.title))}`);
      } finally {
        go();
      }
      ktrl("conversation", "switch", s, "conversation");
      // An agent that never got a message has no conversation yet: its process starts with the first one.
      await until("agent in the view", () => show(s).agents.some((a) => a.state === "running" && a.view === "conversation") && !show(s).terminals.length && tops().length <= 1);
      const handoffs = view(s).items.filter(isHandoff);
      assert(handoffs.length === 1 && handoffs[0]!.not_sent, `in the conversation view the summary is there ${handoffs.length} times: ${JSON.stringify(handoffs)}`);
      await turn(s, handoffs[0]!.text!);
      ktrl("conversation", "switch", s, "terminal");
      await until("agent in its terminal", () => show(s).terminals.length === 1 && tops().length === 1);
      seen.push(`${from} to ${to}: not sent (${reason}), notified, typed nowhere, sent from the conversation view`);
      from = to;
    }
    ktrl("conversation", "switch", s, "conversation");
    await until("agent in the view", () => view(s).status === "idle" && tops().length === 1);
    const end = await turn(s, "Reply with only the number the person asked to remember. Use no tools.");
    assert(said(end, "assistant").at(-1)!.includes("4127"), `after two lost summaries the agent said ${JSON.stringify(said(end, "assistant").at(-1))}`);
    ktrl("session", "delete", s, "--force");
    assert(await nothingRuns(), `after the delete: ${JSON.stringify(processes())}`);
    return seen.join("\n         ");
  },

  /** A share at Skip puts the agent in its mode that never asks, and the daemon crashes after it answered there, with the agent idle. The next daemon gives the agent its earlier mode back and keeps that one stored, and a command that needs approval asks again (t-xx99qb8z). Several rounds, since the order of two of the daemon's threads decides it. */
  async skipcrash() {
    await openIn("conversation");
    // acceptEdits runs an echo into a file without asking.
    const [earlier, skipMode] = agent === "claude" ? ["default", "bypassPermissions"] : ["read-only", "full-access"];
    ktrl("share", "settings", "--enabled", "true");
    const s = create("skipcrash");
    ktrl("conversation", "mode", s, earlier);
    await turn(s, "Reply with only the word ready. Use no tools.");
    const stored = () => view(s).mode;
    assert(stored() === earlier, `before the share the stored mode is ${stored()}`);
    const owed = () => { const db = new Database(join(lab, "ktrlr/data/sessions.db"), { readonly: true }); try { return db.query("SELECT count(*) AS n FROM share_skips").get() as { n: number } } finally { db.close(); } };
    const command = (name: string) => `Run exactly this shell command once, in the current folder, and nothing else: echo lab > ${name}. Then reply with only the word done.`;
    const files: string[] = [];
    /** Answers the request of a tool call that asks, or the view once the turn ended without one. */
    const askOrEnd = async (text: string) => {
      const before = said(view(s), "assistant").length;
      ktrl("conversation", "send", s, text);
      return until("an ask or the end of the turn", () => {
        const now = view(s);
        const ask = (now.items as (Item & { tool?: { status: string; request?: string } })[]).find((i) => i.tool?.status === "asking" && i.tool.request);
        if (ask) return { ask: ask.tool!.request!, view: now };
        return now.status === "idle" && (now.error || said(now, "assistant").length > before) && { ask: undefined, view: now };
      }, 180);
    };
    const decline = async (request: string) => {
      ktrl("conversation", "answer", s, request, "--message", "The lab declines this. Reply with only the word ok.");
      await until("the end of the declined turn", () => view(s).status === "idle", 120);
    };
    const baseline = `lab-${agent}-baseline.txt`;
    files.push(baseline);
    const first = await askOrEnd(command(baseline));
    if (!first.ask) rmSync(join(folder, baseline), { force: true });
    if (!first.ask) throw new NotRun(`in ${earlier} ${agent} ran the command without asking, so an ask after the restart would prove nothing`);
    await decline(first.ask);
    const rounds = Number(process.env.KTRLR_LAB_ROUNDS ?? 3);
    const seen: string[] = [];
    try {
      for (let round = 1; round <= rounds; round += 1) {
        const share = ktrl("share", "create", s, "--ends", "manual").id as string;
        ktrl("share", "level", share, "skip");
        // An idle codex takes the skip mode when its process starts again, with the next message.
        const ready = agent === "codex" ? ["starting", "on"] : ["on"];
        await until("skip on", () => ready.includes(ktrl("share", "show", share).skip_state), 120);
        const atSkip = `lab-${agent}-skip-${round}.txt`;
        files.push(atSkip);
        const ran = await askOrEnd(command(atSkip));
        if (ran.ask) await decline(ran.ask);
        assert(!ran.ask, `round ${round}: at Skip ${agent} asked before it ran the command`);
        assert(existsSync(join(folder, atSkip)), `round ${round}: at Skip the command did not run: ${JSON.stringify(said(ran.view, "assistant").at(-1))}`);
        const skipState = ktrl("share", "show", share).skip_state;
        assert(skipState === "on", `round ${round}: after a turn at Skip the share's skip state is ${skipState}`);
        const storedAtSkip = stored();
        assert(owed().n === 1, `round ${round}: no row owes the earlier mode at Skip`);
        const before = agents();
        await stopDaemon("crash");
        await startDaemon();
        await until("nothing owed", () => owed().n === 0, 90);
        if (agent === "codex") await until("the end of the codex in full access", () => !agents().some((pid) => before.includes(pid)), 60);
        else await until("claude in the view", () => view(s).status === "idle", 60);
        const storedAfter = stored();
        const now = agents();
        const which = now.length === 1 && before.length === 1 && now[0] === before[0] ? "the same process" : now.length === 0 ? "its process in the skip mode ended" : `processes ${before} then ${now}`;
        const askedFor = `lab-${agent}-asked-${round}.txt`;
        files.push(askedFor);
        const after = await askOrEnd(command(askedFor));
        if (after.ask) await decline(after.ask);
        const line = `round ${round}: stored ${storedAtSkip} at Skip and ${storedAfter} after the crash, ${which}; ${after.ask ? "asked" : "ran it without asking"}`;
        seen.push(line);
        assert(storedAfter === earlier, line);
        // A claude started again takes the stored mode by itself, which is not what this checks.
        if (agent === "claude" && which !== "the same process") throw new NotRun(line);
        assert(after.ask && !existsSync(join(folder, askedFor)), line);
      }
    } finally {
      for (const name of files) rmSync(join(folder, name), { force: true });
    }
    ktrl("session", "delete", s, "--force");
    assert(await nothingRuns(), `after the delete: ${JSON.stringify(processes())}`);
    return `${earlier} before Skip (${skipMode} at it), asked in ${earlier} before the share\n         ${seen.join("\n         ")}`;
  },
};

const picked = cleans ? [] : args.length ? args : Object.keys(checks).filter((name) => !byName.includes(name));
const unknown = picked.filter((name) => !(name in checks));
if (unknown.length) stop(`no check ${unknown.join(", ")}; there are: ${Object.keys(checks).join(", ")}`);
if (!existsSync(ktrlPath)) stop("no target/debug/ktrl: mise run cargo build --locked -p ktrl");
if (!existsSync(hc)) stop(`no installed herdr-core at ${hc}: start Ktrlr once`);

const realLogin = join(home, ".codex/auth.json");
const login = join(codexHome, "auth.json");
// Resolved, as claude keys its trust and as lsof shows it.
const folder: string = cleans ? JSON.parse(readFileSync(record, "utf8")).folder : prepare();

/** Makes the lab's folders. Refuses before that. Answers the folder the agents work in. */
function prepare(): string {
  if (named && !existsSync(join(named, ".git"))) stop(`${named} is not a git repository`);
  if (agent === "claude") refuseUntrusted();
  if (usesCodex) refuseOldLogin();
  const place = named ?? join(labs, `${agent}-repo`);
  if (!existsSync(place)) {
    mkdirSync(place, { recursive: true });
    const git = (...call: string[]) => Bun.spawnSync(["git", "-C", place, ...call]);
    git("init", "-q");
    git("-c", "user.name=demo", "-c", "user.email=demo@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "start");
  }
  const folder = realpathSync(place);
  if (processes(folder).length) stop(`something works in ${folder} already. If a lab that was killed left it: bun scripts/agent-lab.ts ${agent} clean`);
  mkdirSync(labs, { recursive: true });
  // Fails when another run took the folder just now.
  mkdirSync(lab, { mode: 0o700 });
  // In one move: `clean` may read it now.
  writeFileSync(`${record}.new`, JSON.stringify({ pid: process.pid, folder }));
  renameSync(`${record}.new`, record);
  for (const dir of ["ktrlr", "tmp", "s"]) mkdirSync(join(lab, dir), { mode: 0o700 });
  return folder;
}
type Run = { lab: string; folder: string; lives: boolean };
/** The labs of the agent that did not end, and whether the script of each still runs. */
function runs(): Run[] {
  const found = (existsSync(labs) ? [...new Bun.Glob(`${agent}*/run.json`).scanSync(labs)] : []).map((path) => ({ lab: path.slice(0, path.indexOf("/")), ...JSON.parse(readFileSync(join(labs, path), "utf8")) }));
  // After the records, or a run that starts now would look like one whose script is gone.
  const scripts = Bun.spawnSync(["/bin/ps", "-axww", "-o", "pid=,command="]).stdout.toString().split("\n").filter((line) => line.includes("agent-lab.ts")).map((line) => parseInt(line));
  return found.map(({ lab, folder, pid }) => ({ lab, folder, lives: scripts.includes(pid) }));
}
/** Cleans each lab of the agent whose script is gone, in a process of its own. */
function cleanLeftovers(): never {
  const left = runs().filter((run) => !run.lives);
  if (!left.length) console.log(`${agent}  no lab was left behind`);
  const codes = left.map((run) => Bun.spawnSync([process.execPath, import.meta.path, agent, "clean", run.lab.slice(agent.length)], { stdio: ["ignore", "inherit", "inherit"] }).exitCode);
  process.exit(codes.some((code) => code !== 0) ? 1 : 0);
}
/** ktrlr would mark any other folder as trusted in the person's own ~/.claude.json. */
function refuseUntrusted() {
  if (!named) stop("claude needs --folder with a git repo it trusts already: start claude there once and accept");
  const config = join(home, ".claude.json");
  const trusted = existsSync(config) && JSON.parse(readFileSync(config, "utf8")).projects?.[realpathSync(named)]?.hasTrustDialogAccepted === true;
  if (!trusted) stop(`claude does not trust ${realpathSync(named)} yet: start claude there once and accept`);
}
/** codex refreshes a login in the last five minutes before it expires. When it cannot read when that is, it does so eight days after the last time. */
function refuseOldLogin() {
  if (!existsSync(realLogin)) stop(`no codex login at ${realLogin}`);
  let hoursLeft = Infinity;
  try {
    const { tokens, last_refresh } = JSON.parse(readFileSync(realLogin, "utf8"));
    if (tokens) hoursLeft = (renewedAt(tokens.access_token, last_refresh) - Date.now()) / 3_600_000;
  } catch {
    // Without the error, which can quote the file.
    stop(`cannot read the codex login at ${realLogin}`);
  }
  if (!(hoursLeft > 1)) stop("codex would renew its login within the hour, in the lab: use codex yourself once that is due, then run this again");
}
function renewedAt(token: string, lastRefresh: string): number {
  try {
    const { exp } = JSON.parse(Buffer.from(token.split(".")[1]!, "base64url").toString());
    if (typeof exp === "number") return exp * 1000;
  } catch {}
  return Date.parse(lastRefresh) + 8 * 24 * 3_600_000;
}

let core: number | undefined;
/** Ends all of the lab. Answers what it could not end. */
function cleanUp(): string[] {
  core ??= coreOfLab();
  // A stopped core would take no other call.
  if (core) try { process.kill(core, "SIGCONT"); } catch {}
  for (const call of calls) if (call.exitCode === null) try { process.kill(-call.pid, "SIGKILL"); } catch {}
  for (const s of tryKtrl("session", "list").out?.sessions ?? []) tryKtrl("session", "delete", s.id, "--force");
  // The one that runs, which a ktrl call may have started. The core goes after it, as a daemon would start it again.
  tryKtrl("daemon", "stop");
  if (daemon?.exitCode === null) daemon.kill("SIGKILL");
  Bun.spawnSync([hc, "server", "stop"], { env, cwd: lab, timeout: 20_000 });
  const left: string[] = [];
  if (lstatSync(login, { throwIfNoEntry: false })) {
    if (lstatSync(login).isSymbolicLink()) rmSync(login);
    else left.push(`codex refreshed its login into ${login}: your own ${realLogin} may no longer work, so log in again if codex asks`);
  }
  // Another run in the same folder has its own agents there.
  const shared = cleans && runs().some((run) => run.lives && run.folder === folder);
  const inLab = () => [...(shared ? [] : processes()).map((p) => `${p.pid} ${p.program}`), ...ps("pid=,command=").filter((line) => line.includes(`${lab}/`)), ...(core && ps("pid=").some((pid) => Number(pid) === core) ? [`${core} core`] : [])];
  for (const end = Date.now() + 6000; Date.now() < end && inLab().length; ) Bun.sleepSync(200);
  return [...left, ...inLab()];
}
function finish(code: number): never {
  const left = cleanUp();
  if (!left.length) rmSync(record);
  console.log(left.length ? `${agent}  LEFT: ${left.join("; ")}` : `${agent}  nothing of the lab runs. Logs: ${lab}`);
  process.exit(left.length ? 1 : code);
}
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, () => finish(130));
if (cleans) finish(0);

let failures = 0;
try {
  if (usesCodex) {
    mkdirSync(codexHome, { mode: 0o700 });
    symlinkSync(realLogin, login);
    writeFileSync(join(codexHome, "config.toml"), `check_for_update_on_startup = false\nmodel_reasoning_effort = "low"\n\n[projects.${JSON.stringify(folder)}]\ntrust_level = "trusted"\n`);
  }
  await openIn("conversation");
  await startDaemon();
  for (const name of picked) {
    const began = Date.now();
    let line: string;
    try {
      line = `pass     ${name}: ${await checks[name]!()}`;
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      if (!(error instanceof NotRun)) failures += 1;
      line = `${error instanceof NotRun ? "not run " : "fail    "} ${name}: ${why}`;
      // The next check counts processes, so it starts from none.
      for (const s of tryKtrl("session", "list").out?.sessions ?? []) tryKtrl("session", "delete", s.id, "--force");
    }
    console.log(`${agent}  ${line}  (${Math.round((Date.now() - began) / 1000)} s)`);
    core ??= coreOfLab();
  }
} catch (error) {
  failures += 1;
  console.error(`agent-lab: ${error instanceof Error ? error.message : error}`);
}
finish(failures ? 1 : 0);
