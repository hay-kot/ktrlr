import { describe, expect, test } from "bun:test";
import { labPids, type Row } from "./pi-lab-pids";

const root = "/var/tmp/ktrlr-1234/pi";
const otherRoot = "/var/tmp/ktrlr-1234/pi2";
const hc = "/Users/demo/.local/share/ktrlr/bin/hc";
const herdr = "/Users/demo/.local/share/ktrlr/core/0.1.23/Herdr Core.app/Contents/MacOS/herdr-core";
const hold = (where: string) => `${herdr} hold --socket ${where}/state/herdr-core/s/s.holder.1.sock`;
const row = (pid: number, ppid: number, program: string, command = program): Row => ({ pid, ppid, program, command });

// launchd, the user's shell running pi-lab, and the real core of the installed app with a terminal of its own.
const machine: Row[] = [
  row(1, 0, "/sbin/launchd"),
  row(500, 1, "/bin/zsh"),
  row(501, 500, "/bin/bash", "bash scripts/pi-lab down"),
  row(502, 501, "/bin/bash", "bash scripts/pi-lab down"),
  row(503, 502, "bun", "bun scripts/pi-lab-pids.ts"),
  row(600, 1, hc, `${hc} --hc-launchd /tmp/hc-launchd-1/ready`),
  row(601, 600, herdr, hold("/Users/demo/.local/state")),
  row(602, 601, "/bin/zsh"),
  row(700, 1, hc, `${hc} --hc-launchd /tmp/hc-launchd-2/ready`),
  row(701, 700, herdr, hold(otherRoot)),
  row(702, 701, "pi"),
];
const lab: Row[] = [
  row(800, 1, "ktrl", "ktrl daemon run"),
  row(801, 800, "pi"),
  row(900, 1, hc, `${hc} --hc-launchd /tmp/hc-launchd-3/ready`),
  row(901, 900, herdr, hold(root)),
  row(902, 901, "/bin/bash"),
  row(903, 902, "pi"),
];
const socket = (where: string, name: string) => `${where}/state/herdr-core/s/${name}.sock`;
// The sockets lsof reports: the real core and its holder, the other lab's, and the lab's when they run.
const realSockets: [number, string[]][] = [
  [600, [socket("/Users/demo/.local", "server")]],
  [601, [socket("/Users/demo/.local", "holder")]],
  [700, [socket(otherRoot, "server")]],
  [701, [socket(otherRoot, "holder")]],
];
const labSockets: [number, string[]][] = [
  [900, [socket(root, "server")]],
  [901, [socket(root, "holder")]],
];
const select = (rows: Row[], { withAgentDir = [] as number[], sockets = realSockets, self = 503 } = {}) =>
  labPids(rows, { root, withAgentDir: new Set(withAgentDir), sockets: new Map(sockets), self });

describe("labPids", () => {
  test("takes the running lab: its daemon, its core, the core's holders and what they started", () => {
    expect(select([...machine, ...lab], { withAgentDir: [800, 801], sockets: [...realSockets, ...labSockets] })).toEqual([800, 801, 900, 901, 902, 903]);
  });

  test("an orphaned holder, whose dead core left it to launchd, takes the holder and what it started, never pid 1", () => {
    const orphan = [row(901, 1, herdr, hold(root)), row(902, 901, "/bin/bash"), row(903, 902, "pi")];
    expect(select([...machine, ...orphan], { sockets: [...realSockets, labSockets[1]!] })).toEqual([901, 902, 903]);
  });

  test("a holder's parent is the lab's core only when it is a herdr-core or hc with a socket in the lab", () => {
    const underShell = [row(950, 1, "/bin/zsh"), row(901, 950, herdr, hold(root))];
    expect(select([...machine, ...underShell], { sockets: [labSockets[1]!] })).toEqual([901]);
    const underOtherCore = [row(901, 700, herdr, hold(root))];
    expect(select([...machine, ...underOtherCore], { sockets: [...realSockets, labSockets[1]!] })).toEqual([901]);
  });

  test("a dead lab takes nothing, beside another lab and the real core", () => {
    expect(select(machine)).toEqual([]);
  });

  test("a socket of a program that is not herdr-core or hc takes nothing", () => {
    expect(select([...machine, row(990, 1, "/usr/bin/nc")], { sockets: [[990, [socket(root, "server")]]] })).toEqual([]);
  });

  test("never starts from pid 1 or less", () => {
    expect(select(machine, { withAgentDir: [0, 1] })).toEqual([]);
  });

  test("refuses when a start is the caller or one of its ancestors", () => {
    for (const pid of [500, 501, 502, 503]) expect(() => select(machine, { withAgentDir: [pid] })).toThrow(/ancestor/);
  });

  test("refuses when the caller runs under a process of the lab", () => {
    const inside = [...lab, row(1000, 903, "/bin/bash", "bash scripts/pi-lab down"), row(1001, 1000, "bun")];
    expect(() => select([machine[0]!, ...inside], { withAgentDir: [800], sockets: labSockets, self: 1001 })).toThrow(/ancestor/);
  });
});
