#!/usr/bin/env python3
"""How much CPU the app uses, and how often it draws, in fixed scenarios.

    scripts/bench.py [--bin target/release/ktrlr] [--seconds 20] [--sample]

Runs the app on its own temporary home and core session, so nothing of yours
is touched; prints the artifact folder and keeps it after cleanup. Requires hc
on PATH and the Python running this script. Every scenario set uses only Python
fixture programs. The window must stay
visible while it runs (hidden windows aren't drawn, which flatters the
numbers). Per scenario: CPU % of the app, the core and its holder
(averaged over the run, 100 = one core), and draws per second (window
renders, terminal renders, terminal grid paints). --sample also takes a
macOS `sample` profile per scenario into the bench folder.
"""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
import shlex
import shutil
import subprocess
import sys
import threading
import time
import tempfile

ROOT = None
SESSION = None
HERE = os.path.dirname(os.path.abspath(__file__))

# Like an agent: a spinner line redrawn in place, text streaming below it.
AGENT = r"""
import sys, time, itertools
sys.stdout.write("\033]7501;state=working:app=pi\033\\")
words = "the quick brown fox reads the diff and writes a careful patch for the failing test".split()
spin = itertools.cycle("|/-\\")
n = 0
while True:
    n += 1
    line = " ".join(words[(n + i) % len(words)] for i in range(12))
    sys.stdout.write(f"\r\033[K{line} {n}\n\033[2m{next(spin)} working {n // 20}s\033[0m")
    sys.stdout.flush()
    time.sleep(0.05)
"""

# Like an agent's screen while it works: a screenful once, then its status line
# redrawn in place 10 times a second, and a new line now and then.
TUI = r"""
import sys, time, itertools
w = sys.stdout.write
w("\033]7501;state=working:app=pi\033\\")
for i in range(40):
    w(f"\033[3{i % 7 + 1}m{i:3}\033[0m the agent read the diff, ran the tests and wrote a careful patch\r\n")
spin = itertools.cycle("\u280b\u2819\u2839\u2838\u283c\u2834\u2826\u2827\u2807\u280f")
n = 0
while True:
    n += 1
    if n % 20 == 0:
        w(f"\r\033[2K{n:5} another line of output\r\n")
    w(f"\r\033[2K\033[36m{next(spin)}\033[0m working {n // 10}s  esc to interrupt")
    sys.stdout.flush()
    time.sleep(0.1)
"""

# Agents that only report: idle, or working without a word of output (the
# spinners are all that moves), or working with a title that animates
# (in front, or after a prefix).
REPORTS = r"""
import sys, time, itertools
state = sys.argv[1]
sys.stdout.write(f"\033]7501;state={'idle' if state == 'idle' else 'working'}:app=pi\033\\")
sys.stdout.flush()
spin = itertools.cycle("\u280b\u2819\u2839\u2838\u283c\u2834\u2826\u2827\u2807\u280f")
while True:
    if state == "title":
        sys.stdout.write(f"\033]2;{next(spin)} working\007")
        sys.stdout.flush()
    if state == "prefixed":  # omp's: the spinner after a prefix
        sys.stdout.write(f"\033]2;\u03c0 {next(spin)} task\007")
        sys.stdout.flush()
    time.sleep(0.1)
"""


def env():
    """Not the caller's environment: an agent's terminal carries a session token and a core socket, and its HOME holds
    real sessions. Everything runs on the made-up home from scripts/demo-home."""
    if sys.platform == "win32":
        e = dict(os.environ)
    else:
        demo = f"{ROOT}/demo"
        e = {k: os.environ[k] for k in ("LANG", "LC_ALL", "TERM", "TMPDIR", "DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS") if k in os.environ}
        e.update(
            HOME=demo, USER="demo", LOGNAME="demo", HOSTNAME="demo-mac", KTRLR_HOST_NAME="demo-mac",
            PATH=f"{demo}/.local/bin:{demo}/.local/share/ktrlr/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",
            KTRLR_RELEASES_URL="http://127.0.0.1:9/releases",  # no update check, and none installed
        )
    e.update(
        KTRLR_OPEN_INACTIVE="1",
        KTRLR_DAEMON_BENCH=f"{ROOT}/daemon.jsonl",
        KTRLR_APP_HOME=f"{ROOT}/home",
        HC_SESSION=SESSION,  # Short name avoids macOS socket-path limits.
        KTRLR_HC_SESSION=SESSION,
        XDG_STATE_HOME=f"{ROOT}/state",
        PYTHONIOENCODING="utf-8",
        KTRLR_APP_NO_SOUND="1",
        KTRLR_APP_BENCH=f"{ROOT}/frames.jsonl",
        WAYLAND_DISPLAY=os.environ.get("WAYLAND_DISPLAY", ""),
    )
    for key in ("HC_SOCKET", "HC_TERMINAL_ID", "HC_TERMINAL_SOCKET", "HC_SCOPE"):
        e.pop(key, None)
    e["XDG_CONFIG_HOME"] = f"{ROOT}/config"
    return e


def do(bin, command, args=None):
    cmd = [bin, "do", command] + ([json.dumps(args)] if args else [])
    # A fresh window takes a moment to read its layout and refuses until then.
    for _ in range(50):
        out = subprocess.run(cmd, env=env(), capture_output=True, text=True)
        if out.returncode == 0 or "unavailable" not in out.stdout + out.stderr:
            break
        time.sleep(0.2)
    if out.returncode != 0:
        sys.exit(f"bench: {command} failed: {out.stdout}{out.stderr}")
    return json.loads(out.stdout or "{}")


def windows_process(pid):
    """Process CPU seconds and working set, using the same one-core CPU scale as ps."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4

    class Memory(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
            (name, ctypes.c_size_t) for name in (
                "peak", "working", "pool_peak", "pool", "nonpaged_peak", "nonpaged", "pagefile", "pagefile_peak")]

    memory = Memory()
    memory.cb = ctypes.sizeof(memory)
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Memory), wintypes.DWORD]
    handle = kernel.OpenProcess(0x0400 | 0x0010, False, pid)
    if not handle:
        return None, None
    try:
        created, exited, system, user = (wintypes.FILETIME() for _ in range(4))
        cpu = None
        if kernel.GetProcessTimes(handle, ctypes.byref(created), ctypes.byref(exited), ctypes.byref(system), ctypes.byref(user)):
            ticks = lambda t: (t.dwHighDateTime << 32) + t.dwLowDateTime
            cpu = (ticks(system) + ticks(user)) / 1e7
        rss = memory.working / 1024**2 if psapi.GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.cb) else None
        return cpu, rss
    finally:
        kernel.CloseHandle(handle)


def window_state(pid):
    """Windows observations only: visible does not imply unoccluded or presented."""
    if sys.platform != "win32":
        return {"visibility": "unavailable", "activity": "unavailable", "display_hz": None, "occlusion": "unavailable"}
    user = ctypes.WinDLL("user32")
    user.GetForegroundWindow.restype = wintypes.HWND
    user.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
    user.GetWindow.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    for name in ("IsWindowVisible", "IsIconic"):
        getattr(user, name).argtypes = [wintypes.HWND]
    windows = []
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(hwnd, _):
        owner = wintypes.DWORD()
        user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and not user.GetWindow(hwnd, 4):  # unowned top-level window
            windows.append(hwnd)
        return True
    user.EnumWindows(callback_type(visit), 0)
    if not windows:
        return {"visibility": "no-window", "activity": "unavailable", "display_hz": None, "occlusion": "unavailable"}
    hwnd = next((w for w in windows if user.IsWindowVisible(w)), windows[0])
    class Monitor(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("monitor", wintypes.RECT), ("work", wintypes.RECT),
                    ("flags", wintypes.DWORD), ("device", wintypes.WCHAR * 32)]
    user.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
    user.MonitorFromWindow.restype = wintypes.HANDLE
    user.GetMonitorInfoW.argtypes = [wintypes.HANDLE, ctypes.POINTER(Monitor)]
    monitor = Monitor()
    monitor.cb = ctypes.sizeof(monitor)
    gdi = ctypes.WinDLL("gdi32")
    gdi.CreateDCW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.LPVOID]
    gdi.CreateDCW.restype = wintypes.HDC
    gdi.GetDeviceCaps.argtypes = [wintypes.HDC, ctypes.c_int]
    gdi.DeleteDC.argtypes = [wintypes.HDC]
    dc = gdi.CreateDCW("DISPLAY", monitor.device, None, None) if user.GetMonitorInfoW(user.MonitorFromWindow(hwnd, 2), ctypes.byref(monitor)) else None
    hz = gdi.GetDeviceCaps(dc, 116) if dc else 0
    if dc:
        gdi.DeleteDC(dc)
    return {"visibility": "minimized" if user.IsIconic(hwnd) else "visible" if user.IsWindowVisible(hwnd) else "hidden",
            "activity": "foreground" if user.GetForegroundWindow() == hwnd else "background",
            "display_hz": hz if hz > 1 else None, "occlusion": "unavailable"}


def cpu_seconds(pid):
    """Total CPU time of a process so far ([[dd-]hh:]mm:ss[.ff])."""
    if sys.platform == "win32":
        return windows_process(pid)[0]
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    if not out:
        return None
    days, _, rest = out.rpartition("-")
    parts = [float(p) for p in rest.split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return secs + (int(days) * 86400 if days else 0)


def rusage(pid):
    """macOS: instructions, cycles, energy (nJ) and idle wakeups so far.

    CPU % depends on which core ran us (Apple Silicon moves work between
    fast and slow cores); instructions and energy don't."""
    if sys.platform != "darwin":
        return None
    import ctypes
    lib = ctypes.CDLL("/usr/lib/libproc.dylib")
    buf = (ctypes.c_uint64 * 64)()  # rusage_info_v6: 16-byte uuid, then u64 fields
    if lib.proc_pid_rusage(int(pid), 6, ctypes.byref(buf)) != 0:
        return None
    f = lambda i: buf[2 + i]  # skip the uuid
    # CPU times are in mach time units (not ns on Apple Silicon).
    tb = (ctypes.c_uint32 * 2)()
    ctypes.CDLL("/usr/lib/libSystem.dylib").mach_timebase_info(ctypes.byref(tb))
    ns = lambda t: t * tb[0] // tb[1]
    return {"instructions": f(29), "cycles": f(30), "energy_nj": f(40), "wakeups": f(2) + f(3), "user_ns": ns(f(0)), "system_ns": ns(f(1))}


def rss_mb(pid):
    if sys.platform == "win32":
        rss = windows_process(pid)[1]
        return round(rss) if rss is not None else None
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return round(int(out) / 1024) if out else None


def core_pids():
    out = subprocess.run(["hc", "server", "status", "--json"], env=env(), capture_output=True, text=True).stdout
    s = json.loads(out or "{}")
    holders = [h["pid"] for h in s.get("holders", [])]
    return s.get("pid"), holders


def end_terminals():
    """Every terminal of the bench's core: they outlive `server stop` (their
    holder keeps them), and runs piling up end in too many open files."""
    out = subprocess.run(["hc", "ls", "--json"], env=env(), capture_output=True, text=True).stdout
    for t in json.loads(out or "{}").get("terminals", []):
        subprocess.run(["hc", "kill", t["address"]], env=env(), capture_output=True)


def frames_since(offset):
    with open(f"{ROOT}/frames.jsonl") as f:
        lines = f.readlines()[offset:]
    rows = [json.loads(l) for l in lines if l.strip()]
    n = max(len(rows), 1)
    totals = {k: sum(r.get(k, 0) for r in rows) for k in ("window", "terminal", "grid", "rows", "window_ms", "frame_ms", "scripts", "script_ms", "materialize", "materialize_ms")}
    result = {k: round(v / n, 1) for k, v in totals.items()}
    for k in ("frame_p99_ms", "frame_max_ms", "ui_late_max_ms"):
        result[k] = round(max((r.get(k, 0) for r in rows), default=0), 2)
    parts = {}
    for r in rows:
        for name, p in r.get("parts", {}).items():
            sums = parts.setdefault(name, {"renders": 0, "ms": 0, "max_ms": 0, "notifies": 0})
            for k in ("renders", "ms", "notifies"):
                sums[k] = round(sums[k] + p[k], 3)
            sums["max_ms"] = max(sums["max_ms"], p["max_ms"])
    result["parts"] = parts
    result["render_to_paint_ms"] = round(totals["frame_ms"] / totals["window"], 3) if totals["window"] else None
    return result


def ktrl(*args, stdin=None):
    exe = os.path.join(os.path.dirname(BIN), "ktrl.exe" if sys.platform == "win32" else "ktrl")
    out = subprocess.run([exe, *args], env=env(), input=stdin, capture_output=True, text=True)
    if out.returncode != 0:
        sys.exit(f"bench: ktrl {' '.join(args)} failed: {out.stdout}{out.stderr}")
    return json.loads(out.stdout or "{}")


def daemon_pid():
    status = ktrl("daemon", "status")
    if not status.get("data_home", "").startswith(ROOT):
        sys.exit("bench: the daemon that answers is not the bench's own")
    return status["pid"]


def make_sessions(first, last):
    """Sessions on real checkouts, each with a few files changed. Their origin is a folder, so nothing asks a forge."""
    git = lambda *a: subprocess.run(["git", *a], env=env(), check=True, capture_output=True)
    seed = f"{ROOT}/repos/seed"
    for d in range(0 if os.path.exists(seed) else 20):
        os.makedirs(f"{seed}/src/part{d}")
        for i in range(20):
            with open(f"{seed}/src/part{d}/file{i}.txt", "w") as f:
                f.write("".join(f"line {n} of file {i}\n" for n in range(60)))
    if not os.path.exists(f"{seed}/.git"):
        git("init", "-q", seed)
        git("-C", seed, "add", "-A")
        git("-C", seed, "commit", "-q", "-m", "seed")
    rows = []
    for n in range(first, last):
        path = f"{ROOT}/repos/work{n}"
        git("clone", "-q", "--local", seed, path)
        for i in range(3):
            with open(f"{path}/src/part{i}/file{n % 20}.txt", "a") as f:
                f.write("changed\n")
        rows.append({"name": f"work {n}", "path": path, "no_agent": True})
    ktrl("session", "create", "--wait", "--input", "-", stdin=json.dumps(rows))


def show_session(name):
    """Brings a session's first tab that is not its plain shell on screen."""
    sid = next(s["id"] for s in ktrl("session", "list")["sessions"] if s["name"] == name)
    for _ in range(50):
        subprocess.run([BIN, "do", "space.select", json.dumps({"id": sid})], env=env(), capture_output=True)
        world = json.loads(subprocess.run([BIN, "ls"], env=env(), capture_output=True, text=True).stdout or "{}")
        tabs = [t["id"] for s in world.get("spaces", []) if s["id"] == sid.rsplit("/", 1)[-1] for t in s["tabs"] if not t["id"].endswith(":shell")]
        if tabs:
            do(BIN, "tab.select", {"id": tabs[0]})
            return sid
        time.sleep(0.2)
    sys.exit(f"bench: the window never showed session {name}")


def many(app, a, agent, tui):
    """A day with many sessions: most quiet, some with agents that print, and each page on screen in turn."""
    make_sessions(0, a.sessions - a.busy - 1)
    paths = [f"{ROOT}/repos/busy{n}" for n in range(a.busy)] + [f"{ROOT}/repos/chat"]
    for path in paths:
        subprocess.run(["git", "clone", "-q", "--local", f"{ROOT}/repos/seed", path], env=env(), check=True, capture_output=True)
    rows = [{"name": f"busy {n}", "path": paths[n], "agent": shlex.join(agent if n % 2 else tui)} for n in range(a.busy)]
    rows.append({"name": "chat", "path": paths[-1], "agent": "claude"})
    ktrl("session", "create", "--wait", "--input", "-", stdin=json.dumps(rows))
    tree = {"title": "Bench epic", "type": "epic", "children": [{"title": f"Task {n} of the made-up plan"} for n in range(300)]}
    epic = ktrl("task", "create", "--input", "-", stdin=json.dumps(tree))["id"]
    for feature in ("tasks", "drive", "conversation"):
        do(BIN, "feature.set", {"id": feature, "enabled": True})
    step = lambda name, during=None: measure(name, app, a.seconds, a.sample, during=during)
    out = []
    show_session("busy 0")
    out.append(step("many-terminal"))
    chat = show_session("chat")
    do(BIN, "conversation.switch", {"session": chat, "view": "conversation", "force": True})
    for _ in range(4):  # each answer runs to hundreds of lines
        ktrl("session", "send", chat, "long")
        time.sleep(min(a.seconds, 6))
    out.append(step("many-chat", lambda: ktrl("session", "send", chat, "long")))
    for kind in ("tasks", "runs", "drive"):
        out.append(step(f"many-{kind}", lambda: do(BIN, "page.open", {"kind": kind})))
    do(BIN, "page.open", {"kind": "code"})
    busy = show_session("busy 1")
    out.append(step("many-diff", lambda: do(BIN, "diff.open", {"session": busy})))
    # Its agent outlives the daemon by design, so it has to end first.
    ktrl("session", "stop", chat)
    # A change every 100 ms, as agents that work through a task list make them, with the terminal on screen.
    show_session("busy 0")
    stop = threading.Event()
    def burst():
        n = 0
        while not stop.is_set():
            ktrl("task", "update", epic, "--title", f"Bench epic {n}")
            n += 1
            stop.wait(0.1)
    changes = threading.Thread(target=burst)
    changes.start()
    try:
        out.append(step("many-burst"))
    finally:
        stop.set()
        changes.join()
    return out


def daemon_since(offset, took):
    """Per second over the run: every tally of the daemon's bench file, with its largest single value."""
    try:
        with open(f"{ROOT}/daemon.jsonl") as f:
            lines = [json.loads(l) for l in f.readlines()[offset:] if l.strip()]
    except FileNotFoundError:
        return {}
    out = {}
    for line in lines:
        for kind, rows in line["kinds"].items():
            for label, t in rows.items():
                sums = out.setdefault(kind, {}).setdefault(label, {"count": 0, "total": 0, "max": 0})
                sums["count"] += t["count"]
                sums["total"] += t["total"]
                sums["max"] = max(sums["max"], t["max"])
    for rows in out.values():
        for t in rows.values():
            t["per_s"], t["total_per_s"] = round(t["count"] / took, 2), round(t["total"] / took, 1)
    return out


def line_count(path):
    try:
        with open(path) as f:
            return sum(1 for _ in f)
    except FileNotFoundError:
        return 0


def frame_lines():
    try:
        with open(f"{ROOT}/frames.jsonl") as f:
            return sum(1 for _ in f)
    except FileNotFoundError:
        return 0


BIN = None
ONLY = None  # --only: measure this scenario alone (the others are still set up)


def measure(name, app, seconds, sample, settle=3, during=None):
    """`during` runs inside the measured time: what opens a page, so its first draws count."""
    if ONLY and name != ONLY:
        return {"scenario": name, "skipped": True}
    core, holders = core_pids()
    procs = {"app": [app], "core": [core] if core else [], "holder": holders, "daemon": [daemon_pid()]}
    time.sleep(settle)
    every = [p for ps in procs.values() for p in ps]
    before = {k: [cpu_seconds(p) or 0 for p in ps] for k, ps in procs.items()}
    ru_before = [rusage(p) for p in every]
    row = {"scenario": name, "window_start": window_state(app)}
    start, offset, daemon_offset = time.monotonic(), frame_lines(), line_count(f"{ROOT}/daemon.jsonl")
    row["load_average"] = os.getloadavg()[0] if hasattr(os, "getloadavg") else None
    if during:
        during()
    time.sleep(max(0, seconds - (time.monotonic() - start)))
    took = time.monotonic() - start
    after = {k: [cpu_seconds(p) or 0 for p in ps] for k, ps in procs.items()}
    ru_after = [rusage(p) for p in every]
    row["window_end"] = window_state(app)
    for k in procs:
        row[k + "_cpu"] = round(100 * (sum(after[k]) - sum(before[k])) / took, 1)
    if all(ru_before) and all(ru_after):
        d = lambda key: sum(a[key] - b[key] for a, b in zip(ru_after, ru_before)) / took
        row["minstr"] = round(d("instructions") / 1e6, 1)  # million instructions/s, all four
        row["mw"] = round(d("energy_nj") / 1e6, 1)  # mJ/s = mW
        row["wakeups"] = round(d("wakeups"), 1)
        # The app alone: time in its own code, and in the kernel on its behalf
        # (the GPU driver, the window server), which a `sample` profile doesn't show.
        app_ru = (ru_before[0], ru_after[0])
        row["app_user_ms"] = round((app_ru[1]["user_ns"] - app_ru[0]["user_ns"]) / took / 1e6, 1)
        row["app_system_ms"] = round((app_ru[1]["system_ns"] - app_ru[0]["system_ns"]) / took / 1e6, 1)
    row.update(frames_since(offset))
    row["app_mb"], row["daemon_mb"] = rss_mb(app), rss_mb(procs["daemon"][0])
    row["daemon"] = daemon_since(daemon_offset, took)
    if all(ru_before) and all(ru_after):
        row["wakeups_by_pid"] = {k: round(sum(a["wakeups"] - b["wakeups"] for p, b, a in zip(every, ru_before, ru_after) if p in ps) / took, 1) for k, ps in procs.items()}
    if sys.platform == "darwin":  # CPU per thread (ps -M), to see which thread costs
        out = subprocess.run(["ps", "-M", "-p", str(app)], capture_output=True, text=True).stdout
        with open(f"{ROOT}/threads-{name}.txt", "w") as f:
            f.write(out)
    if sample and shutil.which("sample"):
        subprocess.run(["sample", str(app), "8", "-file", f"{ROOT}/sample-{name}.txt"], capture_output=True)
    if "minstr" in row:
        print(f"{name:16} {row['minstr']:7.1f} Minstr/s {row['mw']:6.1f} mW {row['wakeups']:6.1f} wakeups/s  (all four)  "
              f"app: user {row['app_user_ms']} ms/s, kernel {row['app_system_ms']} ms/s", flush=True)
    print(f"{name:16} window {row['window_end']} render-to-paint elapsed {row['render_to_paint_ms']} ms/draw", flush=True)
    print(f"{name:16} app {row['app_cpu']:5.1f}%  core {row['core_cpu']:5.1f}%  holder {row['holder_cpu']:5.1f}%  daemon {row['daemon_cpu']:5.1f}%  "
          f"draws/s window {row['window']:5.1f} terminal {row['terminal']:5.1f} grid {row['grid']:5.1f} rows {row['rows']:6.1f}  "
          f"render {row['window_ms']:5.1f} frame {row['frame_ms']:5.1f} ms/s  "
          f"mods: js {row['scripts']:4.1f}/s {row['script_ms']:5.1f} ms/s, native {row['materialize']:4.1f}/s {row['materialize_ms']:5.1f} ms/s  "
          f"{row['app_mb']} MB",
          flush=True)
    return row


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bin", default=os.path.join(HERE, "..", "target", "release", "ktrlr.exe" if sys.platform == "win32" else "ktrlr"))
    ap.add_argument("--seconds", type=int, default=20)
    ap.add_argument("--sample", action="store_true")
    ap.add_argument("--zoom", type=float, default=1.0)
    ap.add_argument("--set", choices=["all", "spinners", "titles", "idle", "many"], default="all",
                    help="spinners: many spaces of idle agents, one agent working on screen; "
                    "titles: eight agents whose titles spin after a prefix; idle: 1, then 30 sessions on git checkouts with nothing running; "
                    "many: --sessions sessions, --busy of them with agents that print, one step per page, then a burst of events")
    ap.add_argument("--sessions", type=int, default=30)
    ap.add_argument("--busy", type=int, default=8)
    ap.add_argument("--only", help="measure only this scenario, e.g. spinners+stream")
    a = ap.parse_args()
    if a.seconds <= 0:
        ap.error("--seconds must be positive")
    global BIN, ONLY, ROOT, SESSION
    ONLY = a.only
    bin = BIN = os.path.abspath(a.bin)

    ROOT = tempfile.mkdtemp(prefix="ktrlr-bench-", dir=None if sys.platform == "win32" else "/var/tmp")
    SESSION = "hb" + os.path.basename(ROOT)[-6:]
    print(f"bench: {ROOT}", flush=True)
    with open(f"{ROOT}/run.json", "w") as f:
        json.dump(dict(vars(a), bin=bin, python=sys.executable, platform=sys.platform, session=SESSION), f, indent=1)
    os.makedirs(f"{ROOT}/home")
    if sys.platform != "win32":
        subprocess.run([f"{HERE}/demo-home", f"{ROOT}/demo"], check=True, capture_output=True)
        link = f"{ROOT}/demo/.local/bin/ktrl"
        os.remove(link)
        os.symlink(os.path.join(os.path.dirname(bin), "ktrl"), link)
    with open(f"{ROOT}/home/shared.json", "w") as f:
        json.dump({"frame.welcomed": True, "layout": "main"}, f)
    with open(f"{ROOT}/home/settings.json", "w") as f:
        json.dump({"zoom": a.zoom}, f)
    with open(f"{ROOT}/agent.py", "w") as f:
        f.write(AGENT)
    with open(f"{ROOT}/reports.py", "w") as f:
        f.write(REPORTS)
    with open(f"{ROOT}/tui.py", "w") as f:
        f.write(TUI)
    agent = [sys.executable, "-u", f"{ROOT}/agent.py"]
    tui = [sys.executable, "-u", f"{ROOT}/tui.py"]
    reports = lambda state: [sys.executable, "-u", f"{ROOT}/reports.py", state]

    log = open(f"{ROOT}/app.log", "w")
    app = awake = None
    rows = []
    try:
        core = subprocess.run(["hc", "server", "start"], env=env(), capture_output=True, text=True)
        if core.returncode:
            sys.exit(f"bench: core startup failed: {core.stdout}{core.stderr}")
        app = subprocess.Popen([bin], env=env(), stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        print(f"app pid: {app.pid}", flush=True)
        if shutil.which("caffeinate"):  # the display must stay on, or nothing is drawn
            awake = subprocess.Popen(["caffeinate", "-d", "-w", str(app.pid)])
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            try:
                if subprocess.run([bin, "status"], env=env(), capture_output=True, timeout=2).returncode == 0:
                    break
            except subprocess.TimeoutExpired:
                pass
            time.sleep(0.2)
        else:
            sys.exit("bench: the app didn't come up; see " + ROOT + "/app.log")

        if a.set == "idle":
            make_sessions(0, 1)
            rows.append(measure("idle-1-session", app.pid, a.seconds, a.sample, settle=20))
            make_sessions(1, 30)
            # Quiet sessions rest at one git check a minute only after 75 s.
            rows.append(measure("idle-30-sessions", app.pid, a.seconds, a.sample, settle=90))
            return
        if a.set == "many":
            rows.extend(many(app.pid, a, agent, tui))
            return
        if a.set == "spinners":
            for i in range(10):
                do(bin, "space.new", {"name": f"idle{i}", "folder": ROOT, "argv": reports("idle")})
                do(bin, "tab.new", {"argv": reports("idle")})
            do(bin, "space.new", {"name": "bench", "folder": ROOT, "argv": reports("idle")})
            rows.append(measure("all-idle", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "quiet", "argv": reports("quiet")})
            rows.append(measure("spinners", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "tui", "argv": tui})
            rows.append(measure("spinners+tui", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "stream", "argv": agent})
            rows.append(measure("spinners+stream", app.pid, a.seconds, a.sample))
            do(bin, "tab.new", {"name": "title", "argv": reports("title")})
            rows.append(measure("spinners+title", app.pid, a.seconds, a.sample))
            return
        if a.set == "titles":
            do(bin, "space.new", {"name": "bench", "folder": ROOT, "argv": reports("prefixed")})
            for i in range(7):
                do(bin, "tab.new", {"name": f"title{i}", "argv": reports("prefixed")})
            rows.append(measure("eight-prefixed-titles", app.pid, a.seconds, a.sample))
            return
        do(bin, "space.new", {"name": "bench", "folder": ROOT})
        rows.append(measure("idle-shell", app.pid, a.seconds, a.sample))
        for layout in ("terminals", "win98", "main"):
            do(bin, "layout.switch", {"name": layout})
            rows.append(measure(f"idle-{layout}", app.pid, a.seconds, a.sample))
        do(bin, "tab.new", {"name": "agent", "argv": agent})
        rows.append(measure("agent", app.pid, a.seconds, a.sample))
        do(bin, "tab.new", {"name": "tui", "argv": tui})
        rows.append(measure("tui", app.pid, a.seconds, a.sample))
        do(bin, "tab.new", {"name": "four", "argv": agent})
        do(bin, "pane.split", {"direction": "right", "argv": tui})
        do(bin, "pane.split", {"direction": "down", "argv": agent})
        do(bin, "pane.split", {"direction": "down"})
        rows.append(measure("four-panes", app.pid, a.seconds, a.sample))
        # Busy terminals elsewhere, an idle shell on screen.
        do(bin, "tab.select", {"index": 1})
        rows.append(measure("idle-busy-bg", app.pid, a.seconds, a.sample))
        # Ten agents streaming (seven more), one of them on screen.
        for i in range(7):
            do(bin, "tab.new", {"name": f"ten{i}", "argv": agent})
        rows.append(measure("ten-agents", app.pid, a.seconds, a.sample))
    finally:
        with open(f"{ROOT}/results.json", "w") as f:
            json.dump(rows, f, indent=1)
        if app and app.poll() is None:
            app.terminate()
            try:
                app.wait(timeout=10)
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait()
        log.close()
        if awake:
            awake.terminate()
            awake.wait()
        # A release app does not tie its daemon to itself.
        subprocess.run([os.path.join(os.path.dirname(bin), "ktrl"), "daemon", "stop"], env=env(), capture_output=True)
        end_terminals()
        subprocess.run(["hc", "server", "stop"], env=env(), capture_output=True)
        print(f"results: {ROOT}/results.json", flush=True)


if __name__ == "__main__":
    main()
