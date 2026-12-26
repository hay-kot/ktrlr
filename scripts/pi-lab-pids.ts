// The processes of a pi lab (scripts/pi-lab), which its down ends with kill and kill -9. So the selection must never reach
// past the lab: it takes no start of pid 1 or less, no caller or caller's ancestor, and it refuses when what it found
// still holds one of those, as when it runs from a terminal of the lab.
//
//   bun scripts/pi-lab-pids.ts <lab root> <agent dir>   prints the pids, one a line; exits 2 when it refuses

import { readFileSync, readdirSync } from "node:fs";
import { basename } from "node:path";

export type Row = { pid: number; ppid: number; program: string; command: string };
export type Lab = {
  root: string;
  /** Processes with PI_CODING_AGENT_DIR of the lab: its daemon and the pis it started. */
  withAgentDir: Set<number>;
  /** The unix socket paths of each herdr-core and hc process. */
  sockets: Map<number, string[]>;
  /** The caller, whose ancestors are never the lab's. */
  self: number;
};

const isCore = (r: Row | undefined) => r !== undefined && ["herdr-core", "hc"].includes(basename(r.program));

/** The lab's processes, sorted. Throws when they hold pid 1, the caller or one of its ancestors. */
export function labPids(rows: Row[], lab: Lab): number[] {
  const byPid = new Map(rows.map((r) => [r.pid, r]));
  const ancestors = new Set<number>();
  for (let at = byPid.get(lab.self); at && !ancestors.has(at.pid); at = byPid.get(at.ppid)) ancestors.add(at.pid);
  // The core starts through launchd with the user's environment: only its socket in the lab's state folder tells it apart.
  const ofLab = (r: Row | undefined) => isCore(r) && (lab.sockets.get(r!.pid) ?? []).some((path) => path.startsWith(`${lab.root}/state/`));
  const holds = `hold --socket ${lab.root}/state/`;
  const seeds = new Set(lab.withAgentDir);
  for (const r of rows) {
    if (ofLab(r)) seeds.add(r.pid);
    if (!isCore(r) || !r.command.includes(holds)) continue;
    seeds.add(r.pid);
    // A dead core leaves its holders to launchd: a parent counts only when it is a core of this lab itself.
    if (ofLab(byPid.get(r.ppid))) seeds.add(r.ppid);
  }
  for (const pid of seeds) if (pid <= 1 || !byPid.has(pid)) seeds.delete(pid);
  const children = new Map<number, number[]>();
  for (const r of rows) children.set(r.ppid, [...(children.get(r.ppid) ?? []), r.pid]);
  const found = new Set<number>();
  for (const todo = [...seeds]; todo.length; ) {
    const pid = todo.pop()!;
    if (found.has(pid)) continue;
    found.add(pid);
    todo.push(...(children.get(pid) ?? []));
  }
  const unsafe = [...found].filter((pid) => pid <= 1 || ancestors.has(pid));
  if (unsafe.length) throw new Error(`refusing: the lab's processes would take pid 1, this script or one of its ancestors: ${unsafe.join(" ")}`);
  return [...found].sort((a, b) => a - b);
}

/** What a command printed, also when it failed: lsof exits 1 when one of its selections matches nothing. */
function run(command: string[]): string {
  return Bun.spawnSync(command, { stderr: "ignore" }).stdout.toString();
}

function table(): Row[] {
  const commands = new Map<number, string>();
  for (const line of run(["ps", "-A", "-ww", "-o", "pid=,args="]).split("\n")) {
    const [, pid, command] = line.match(/^\s*(\d+)\s(.*)$/) ?? [];
    if (pid) commands.set(Number(pid), command!);
  }
  return run(["ps", "-A", "-o", "pid=,ppid=,comm="]).split("\n").flatMap((line) => {
    const [, pid, ppid, program] = line.match(/^\s*(\d+)\s+(\d+)\s(.*)$/) ?? [];
    return pid ? [{ pid: Number(pid), ppid: Number(ppid), program: program!.trim(), command: commands.get(Number(pid)) ?? "" }] : [];
  });
}

function withAgentDir(agent: string): Set<number> {
  const key = `PI_CODING_AGENT_DIR=${agent}`;
  const found = new Set<number>();
  try {
    for (const pid of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
      try {
        if (readFileSync(`/proc/${pid}/environ`, "utf8").split("\0").includes(key)) found.add(Number(pid));
      } catch {}
    }
    return found;
  } catch {}
  for (const line of run(["ps", "-E", "-A", "-ww", "-o", "pid=,command="]).split("\n")) {
    if (`${line} `.includes(` ${key} `)) found.add(Number(line.trim().split(" ")[0]));
  }
  return found;
}

function sockets(): Map<number, string[]> {
  const found = new Map<number, string[]>();
  let pid = 0;
  for (const line of run(["lsof", "-a", "-U", "-c", "herdr", "-c", "hc", "-Fpn"]).split("\n")) {
    if (line.startsWith("p")) pid = Number(line.slice(1));
    else if (line.startsWith("n/")) found.set(pid, [...(found.get(pid) ?? []), line.slice(1)]);
  }
  return found;
}

if (import.meta.main) {
  const [root, agent] = process.argv.slice(2);
  if (!root?.startsWith("/") || !agent?.startsWith("/")) {
    console.error("usage: bun scripts/pi-lab-pids.ts <lab root> <agent dir>");
    process.exit(64);
  }
  try {
    const pids = labPids(table(), { root, withAgentDir: withAgentDir(agent), sockets: sockets(), self: process.pid });
    if (pids.length) console.log(pids.join("\n"));
  } catch (error) {
    console.error((error as Error).message);
    process.exit(2);
  }
}
