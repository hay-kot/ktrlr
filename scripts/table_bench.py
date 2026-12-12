#!/usr/bin/env python3
"""How fast the Drive table opens, scrolls, jumps, sorts and filters in the app.

    scripts/table_bench.py [--bin target/debug/ktrlr] [--sizes 100k,1m,10m,wide] [--keep]

Writes generated CSV files into a temporary Drive, runs the app on its own
temporary home and core session (nothing of yours is touched), opens each file
in the Drive page and drives the table with `ktrlr do drive.table_show`. Prints
a Markdown table per file:

- open: from `drive.open` until the table answers with rows (one `ktrlr do`
  call each way included);
- index: until the row count is complete;
- frames: the table's own render and paint time per frame (KTRLR_APP_BENCH),
  while it jumps to random rows (a fast scrollbar drag, every page a miss),
  steps a screen at a time, and jumps across columns;
- jump to end: until the last row's cells are on screen;
- sort and filter: until the machine has built the view and it shows;
- RSS of the app and its daemon after the run.

A dev build optimizes dependencies but not the app and daemon crates, so its
frame and sort times are an upper bound on a release build's. Needs hc on PATH.
"""

import argparse
import json
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = SESSION = BIN = None
PROJECT = "local/drive/shared"

CITIES = ["Oslo", "Bergen", "Lisbon", "Porto", "Austin", "Denver", "Kyoto", "Osaka"]
NAMES = ["Ann Berg", "Bob Silva", "Cid Moreau", "Dee Okafor", "Eve Tanaka", "Fay Nilsen", "Gus Ward", "Hal Costa"]
NOTES = ["", "", "Gift wrap", '"Leave at the ""back"" door"', '"Call first,\nthen deliver"']


def rows_of(name):
    return {"100k": 100_000, "1m": 1_000_000, "10m": 10_000_000, "wide": 20_000}[name]


def write_fixture(path, name):
    rnd = random.Random(7)
    rows = rows_of(name)
    with open(path, "w", buffering=1 << 20) as f:
        if name == "wide":
            f.write(",".join(f"c{i}" for i in range(600)) + "\n")
            line = ",".join(str(i * 7 % 1000) for i in range(600)) + "\n"
            for _ in range(rows):
                f.write(line)
            return
        f.write("order_id,customer,city,quantity,unit_price,total,status,ordered_at,note\n")
        lines = []
        for i in range(rows):
            q = rnd.randint(1, 12)
            p = rnd.randint(200, 40000) / 100
            lines.append(f"{100000 + i},{rnd.choice(NAMES)},{rnd.choice(CITIES)},{q},{p:.2f},{q * p:.2f},"
                         f"{rnd.choice(('paid', 'shipped', 'refunded'))},2026-{rnd.randint(1, 12):02d}-{rnd.randint(1, 28):02d},{rnd.choice(NOTES)}\n")
            if len(lines) == 10000:
                f.write("".join(lines))
                lines.clear()
        f.write("".join(lines))


def env():
    e = dict(os.environ)
    e.update(
        KTRLR_APP_HOME=f"{ROOT}/home",
        HC_SESSION=SESSION,
        KTRLR_HC_SESSION=SESSION,
        XDG_STATE_HOME=f"{ROOT}/state",
        XDG_CONFIG_HOME=f"{ROOT}/config",
        KTRLR_APP_NO_SOUND="1",
        KTRLR_APP_BENCH=f"{ROOT}/frames.jsonl",
        KTRLR_DRAW_WHILE_HIDDEN="1",
    )
    for key in ("HC_SOCKET", "HC_TERMINAL_ID", "HC_TERMINAL_SOCKET", "HC_SCOPE", "KTRLR_TOKEN", "KTRLR_SESSION"):
        e.pop(key, None)
    return e


def do(command, args=None, ok=True):
    cmd = [BIN, "do", command] + ([json.dumps(args)] if args is not None else [])
    for _ in range(50):
        out = subprocess.run(cmd, env=env(), capture_output=True, text=True)
        if "unavailable" not in out.stdout + out.stderr:
            break
        time.sleep(0.2)
    reply = json.loads(out.stdout or "{}") if out.stdout.strip().startswith("{") else {"error": out.stdout + out.stderr}
    if ok and (out.returncode != 0 or "error" in reply):
        sys.exit(f"table-bench: {command} failed: {reply}")
    return reply


def wait_for(check, limit=120):
    start = time.monotonic()
    while time.monotonic() - start < limit:
        reply = do("drive.table_show", {}, ok=False)
        if "error" not in reply and check(reply):
            return (time.monotonic() - start) * 1000, reply
        time.sleep(0.005)
    sys.exit(f"table-bench: gave up waiting; the table answers {do('drive.table_show', {}, ok=False)}")


def frame_lines():
    try:
        with open(f"{ROOT}/frames.jsonl") as f:
            return sum(1 for _ in f)
    except FileNotFoundError:
        return 0


def frames_since(offset):
    time.sleep(1.2)  # the bench thread writes a line a second
    with open(f"{ROOT}/frames.jsonl") as f:
        rows = [json.loads(l) for l in f.readlines()[offset:] if l.strip()]
    rows = [r for r in rows if r.get("table_frames")]
    if not rows:
        return {"frames": 0}
    frames = sum(r["table_frames"] for r in rows)
    return {
        "frames": frames,
        "p50": round(statistics.median(r["table_p50_ms"] for r in rows), 2),
        "p99": round(max(r["table_p99_ms"] for r in rows), 2),
        "max": round(max(r["table_max_ms"] for r in rows), 2),
        "cells": round(sum(r["table_cells"] for r in rows) / frames),
    }


def drive(label, moves):
    offset = frame_lines()
    start = time.monotonic()
    for move in moves:
        do("drive.table_show", move)
    took = time.monotonic() - start
    result = frames_since(offset)
    result["calls_per_s"] = round(len(moves) / took, 1)
    print(f"  {label}: {result}", flush=True)
    return result


def rss_mb(pid):
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return round(int(out) / 1024, 1) if out else None


def daemon_pid(app):
    out = subprocess.run(["pgrep", "-P", str(app)], capture_output=True, text=True).stdout.split()
    for pid in out:
        cmd = subprocess.run(["ps", "-o", "command=", "-p", pid], capture_output=True, text=True).stdout
        if "ktrl" in cmd and "daemon" in cmd:
            return int(pid)
    return None


def bench(name, app):
    path = f"bench/{name}.csv"
    size = os.path.getsize(f"{ROOT}/home/data/drive/shared/{path}")
    print(f"{name}: {size / 1e6:.1f} MB", flush=True)
    daemon = daemon_pid(app)
    before = (rss_mb(app), rss_mb(daemon) if daemon else None)
    start = time.monotonic()
    do("drive.open", {"project": PROJECT, "path": path})
    wait_for(lambda r: r["rows"] > 0)
    open_ms = round((time.monotonic() - start) * 1000, 1)
    index_ms, reply = wait_for(lambda r: r["complete"])
    rows = reply["rows"]
    row = {"file": name, "mb": round(size / 1e6, 1), "rows": rows, "open_ms": open_ms, "index_ms": round(open_ms + index_ms, 1)}
    rnd = random.Random(1)
    row["jump"] = drive("random rows", [{"row": rnd.randrange(rows), "column": 0} for _ in range(150)])
    row["step"] = drive("a screen at a time", [{"row": min(rows - 1, 40 * i)} for i in range(150)])
    if name == "wide":
        row["columns"] = drive("random columns", [{"row": rnd.randrange(rows), "column": rnd.randrange(600)} for _ in range(150)])
    do("drive.table_show", {"row": 0, "column": 0})
    start = time.monotonic()
    do("drive.table_show", {"row": rows - 1})
    wait_for(lambda r: r["shown"])
    row["end_ms"] = round((time.monotonic() - start) * 1000, 1)
    if name != "wide":
        for label, ask in (("sort_num_ms", {"sort": 4}), ("sort_text_ms", {"sort": 1}), ("filter_ms", {"sort": None, "filter": "Kyoto"})):
            start = time.monotonic()
            do("drive.table_show", ask)
            wait_for(lambda r: not r["pending"])
            do("drive.table_show", {"row": 0})
            wait_for(lambda r: r["shown"])
            row[label] = round((time.monotonic() - start) * 1000, 1)
        do("drive.table_show", {"filter": "", "sort": None})
        wait_for(lambda r: not r["pending"])
    row["app_mb"] = (before[0], rss_mb(app))
    row["daemon_mb"] = (before[1], rss_mb(daemon) if daemon else None)
    print(f"  {row}", flush=True)
    return row


def table(rows):
    out = ["| File | MB | Rows | Open ms | Index ms | Jump frames p50/p99/max ms | Step frames p50/p99/max ms | Jump to end ms | Sort num ms | Sort text ms | Filter ms | App MB before/after | Daemon MB before/after |",
           "|---|---:|---:|---:|---:|---|---|---:|---:|---:|---:|---|---|"]
    f = lambda r: f"{r.get('p50', '-')}/{r.get('p99', '-')}/{r.get('max', '-')}" if r else "-"
    for r in rows:
        out.append(f"| {r['file']} | {r['mb']} | {r['rows']:,} | {r['open_ms']} | {r['index_ms']} | {f(r['jump'])} | {f(r['step'])} | {r['end_ms']} | "
                   f"{r.get('sort_num_ms', '-')} | {r.get('sort_text_ms', '-')} | {r.get('filter_ms', '-')} | {r['app_mb'][0]}/{r['app_mb'][1]} | {r['daemon_mb'][0]}/{r['daemon_mb'][1]} |")
    for r in rows:
        if "columns" in r:
            out.append(f"\n{r['file']}: random column jumps, frames p50/p99/max {f(r['columns'])} ms, {r['columns'].get('cells')} cells a frame.")
    return "\n".join(out)


def main():
    global ROOT, SESSION, BIN
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", default=os.path.join(HERE, "..", "target", "debug", "ktrlr"))
    ap.add_argument("--sizes", default="100k,1m,10m,wide")
    ap.add_argument("--keep", action="store_true", help="keep the temporary folder and its files")
    a = ap.parse_args()
    BIN = os.path.abspath(a.bin)
    ROOT = tempfile.mkdtemp(prefix="ktrlr-tb-", dir="/var/tmp")
    SESSION = "tb" + os.path.basename(ROOT)[-6:]
    print(f"table-bench: {ROOT}", flush=True)
    os.makedirs(f"{ROOT}/home/data/drive/shared/bench")
    with open(f"{ROOT}/home/shared.json", "w") as f:
        json.dump({"frame.welcomed": True}, f)
    with open(f"{ROOT}/home/features.json", "w") as f:
        json.dump({"drive": True}, f)
    sizes = [s.strip() for s in a.sizes.split(",") if s.strip()]
    for name in sizes:
        start = time.monotonic()
        write_fixture(f"{ROOT}/home/data/drive/shared/bench/{name}.csv", name)
        print(f"wrote {name} in {time.monotonic() - start:.1f} s", flush=True)
    log = open(f"{ROOT}/app.log", "w")
    app = None
    results = []
    try:
        core = subprocess.run(["hc", "server", "start"], env=env(), capture_output=True, text=True)
        if core.returncode:
            sys.exit(f"table-bench: core startup failed: {core.stdout}{core.stderr}")
        app = subprocess.Popen([BIN], env=env(), stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        deadline = time.monotonic() + 60
        while subprocess.run([BIN, "status"], env=env(), capture_output=True).returncode != 0:
            if time.monotonic() > deadline:
                sys.exit(f"table-bench: the app didn't come up; see {ROOT}/app.log")
            time.sleep(0.2)
        # A first open loads the Drive page and starts the daemon's Drive; a small file takes that cost.
        with open(f"{ROOT}/home/data/drive/shared/bench/warm.csv", "w") as f:
            f.write("a,b\n1,2\n")
        do("drive.open", {"project": PROJECT, "path": "bench/warm.csv"})
        wait_for(lambda r: r["complete"])
        for name in sizes:
            results.append(bench(name, app.pid))
    finally:
        if app:
            daemon = daemon_pid(app.pid)
            app.terminate()
            app.wait(timeout=20)
            # The daemon writes into the home as it stops; a cleanup before it exits leaves empty folders behind.
            deadline = time.monotonic() + 20
            while daemon and subprocess.run(["kill", "-0", str(daemon)], capture_output=True).returncode == 0 and time.monotonic() < deadline:
                time.sleep(0.1)
        subprocess.run(["hc", "server", "stop"], env=env(), capture_output=True)
        with open(f"{ROOT}/results.json", "w") as f:
            json.dump(results, f, indent=1)
        if results:
            print("\n" + table(results))
        if a.keep:
            print(f"kept {ROOT}")
        else:
            shutil.rmtree(ROOT, ignore_errors=True)


if __name__ == "__main__":
    main()
