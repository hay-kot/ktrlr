#!/usr/bin/env python3
"""Draws a pointer over a recorded clip. macOS agent sessions cannot move the real pointer, and `ktrlr record` captures
the app's own frame without one, so a clip that scripts its steps through `ktrlr do` shows nothing happen at the hand
of a person. This turns the scene's steps into an ffmpeg overlay: a cursor that glides to each step's target before
the step, a small ring on a click, and a key caption beside the cursor for a keyboard step.

    pointer.py <steps.json> <width> <height> <work-dir>

prints {"inputs": [...], "graph": "..."} for `render`: the graph reads [base], one more input per entry in "inputs"
from index 2 up, and writes [out]. Coordinates are recording pixels (2x), times are seconds into the clip.

steps.json:
    {"start": [x, y], "steps": [
        {"t": 2.6, "do": "click", "at": [x, y]},          the action shows at t: the cursor lands just before it
        {"t": 3.7, "do": "right-click", "at": [x, y]},    a click with a "Right-click" caption
        {"t": 5.0, "do": "point", "at": [x, y]},          a glide with no click, to show where something changes
        {"t": 4.5, "do": "drag", "from": [x, y], "to": [x, y], "start": 3.6},
        {"t": 9.0, "do": "key", "keys": ["Enter"], "label": "Send"}
    ]}
"""
import json
import math
import os
import subprocess
import sys

FONT = os.path.join(os.path.dirname(__file__), "..", "..", "assets", "fonts", "Inter-Medium.ttf")
TIP = 8  # the cursor's tip sits this far into its image, so its shadow fits
RINGS = [(16, 0.55), (26, 0.38), (36, 0.2)]  # radius and opacity of the click ring's frames
RING_STEP = 0.07
LAND = 0.12  # the cursor rests this long on its target before the step
CAPTION_SECS = 1.3


def magick(*args):
    subprocess.run(["magick", *args], check=True)


def draw_cursor(path):
    arrow = [(0, 0), (0, 17), (4, 13), (7, 20), (9.4, 19), (6.6, 12.2), (12, 12.2)]
    points = " ".join(f"{TIP + x * 2.4:.1f},{TIP + y * 2.4:.1f}" for x, y in arrow)
    magick("-size", "56x72", "xc:none", "-fill", "#000000a0", "-draw", f"translate 2,3 polygon {points}", "-blur", "0x2",
           "-fill", "white", "-stroke", "black", "-strokewidth", "2.4", "-draw", f"polygon {points}", path)


def draw_ring(path, radius, opacity):
    size = radius * 2 + 8
    c = size / 2
    magick("-size", f"{size}x{size}", "xc:none", "-fill", "none", "-stroke", f"rgba(255,255,255,{opacity})", "-strokewidth", "4",
           "-draw", f"circle {c},{c} {c + radius},{c}", path)


def draw_caption(path, keys, label):
    """Key caps in a dark box, with a quiet label before them."""
    parts = []
    work = os.path.dirname(path)
    stem = os.path.splitext(os.path.basename(path))[0]
    if label:
        part = os.path.join(work, f"{stem}-label.png")
        magick("-background", "none", "-fill", "#a6a9b1", "-font", FONT, "-pointsize", "26", f"label:{label}", "-gravity", "center",
               "-extent", "%[fx:w+16]x48", part)
        parts.append(part)
    for i, key in enumerate(keys):
        part = os.path.join(work, f"{stem}-key{i}.png")
        magick("-background", "none", "-fill", "#e8e9ec", "-font", FONT, "-pointsize", "26", f"label:{key}", "-trim", "+repage",
               "-gravity", "center", "-background", "none", "-extent", "%[fx:max(w+24,40)]x40", "(", "+clone", "-alpha", "off", "-fill", "#2c2f36",
               "-colorize", "100", "-fill", "none", "-stroke", "#4a4e58", "-strokewidth", "2", "-draw", "roundrectangle 1,1 %[fx:w-2],38 5,5", ")",
               "+swap", "-compose", "over", "-composite", "-gravity", "center", "-extent", "%[fx:w+10]x48", part)
        parts.append(part)
    magick("-background", "none", *parts, "+append", "-bordercolor", "none", "-border", "10x8", "(", "+clone", "-alpha", "off", "-fill", "#17191ee8",
           "-colorize", "100", "-fill", "#17191ee8", "-stroke", "#3a3d45", "-strokewidth", "2", "-draw", "roundrectangle 1,1 %[fx:w-2],%[fx:h-2] 7,7", ")",
           "+swap", "-compose", "over", "-composite", path)


def size_of(path):
    out = subprocess.run(["magick", "identify", "-format", "%w %h", path], check=True, capture_output=True, text=True).stdout
    return tuple(int(v) for v in out.split())


def glide_secs(a, b):
    return min(0.75, 0.3 + math.dist(a, b) / 3200)


def path_of(spec):
    """The cursor's moves as (start, end, from, to) segments; between them it rests where the last one ended."""
    here = tuple(spec["start"])
    moves, clicks, captions = [], [], []
    for step in sorted(spec["steps"], key=lambda s: s.get("start", s["t"])):
        t, kind = step["t"], step["do"]
        if kind == "drag":
            src, dst, start = tuple(step["from"]), tuple(step["to"]), step["start"]
            moves.append((start - LAND - glide_secs(here, src), start - LAND, here, src))
            moves.append((start, t - LAND, src, dst))
            clicks.append((start - 0.02, src))
            here = dst
        elif kind in ("click", "right-click", "point"):
            target = tuple(step["at"])
            end = t - LAND if kind != "point" else t
            moves.append((end - glide_secs(here, target), end, here, target))
            here = target
            if kind != "point":
                clicks.append((t - 0.05, target))
            if kind == "right-click":
                captions.append((t - 0.05, here, [], "Right-click", "left"))
        elif kind == "key":
            captions.append((t - 0.15, here, step["keys"], step.get("label", ""), "below"))
    return moves, clicks, captions


def piecewise(moves, axis, start):
    """An ffmpeg expression for the cursor's x or y at time t: smoothstep between each move's ends."""
    expr = str(moves[-1][3][axis]) if moves else str(start[axis])
    for a, b, p, q in reversed(moves):
        u = f"((t-{a:.3f})/{b - a:.3f})"
        eased = f"({p[axis]}+({q[axis] - p[axis]})*{u}*{u}*(3-2*{u}))"
        expr = f"if(lt(t,{a:.3f}),{p[axis]},if(lt(t,{b:.3f}),{eased},{expr}))"
    return expr


def at_clicks(clicks, k, axis, offset):
    expr = "0"
    for t, at in reversed(clicks):
        expr = f"if(lt(t,{t + (k + 1) * RING_STEP:.3f}),{at[axis] - offset},{expr})"
    return expr


def main():
    spec_path, width, height, work = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    spec = json.load(open(spec_path))
    os.makedirs(work, exist_ok=True)
    moves, clicks, captions = path_of(spec)
    inputs, graph = [], []
    cursor = os.path.join(work, "cursor.png")
    draw_cursor(cursor)
    base = "base"
    index = 2
    if clicks:
        for k, (radius, opacity) in enumerate(RINGS):
            ring = os.path.join(work, f"ring{k}.png")
            draw_ring(ring, radius, opacity)
            inputs.append(ring)
            half = radius + 4
            on = "+".join(f"between(t,{t + k * RING_STEP:.3f},{t + (k + 1) * RING_STEP:.3f})" for t, _ in clicks)
            graph.append(f"[{base}][{index}]overlay=x='{at_clicks(clicks, k, 0, half)}':y='{at_clicks(clicks, k, 1, half)}':eval=frame:enable='{on}'[r{k}]")
            base, index = f"r{k}", index + 1
    inputs.append(cursor)
    graph.append(f"[{base}][{index}]overlay=x='{piecewise(moves, 0, spec['start'])}-{TIP}':y='{piecewise(moves, 1, spec['start'])}-{TIP}':eval=frame[c]")
    base, index = "c", index + 1
    for n, (t, at, keys, label, side) in enumerate(captions):
        caption = os.path.join(work, f"caption{n}.png")
        draw_caption(caption, keys, label)
        w, h = size_of(caption)
        if side == "left":
            # A context menu opens down and to the right of the pointer.
            x, y = max(at[0] - w - 24, 16), max(at[1] - h // 2, 16)
        else:
            x = min(max(at[0] + 34, 16), width - w - 16)
            y = at[1] + 54 if at[1] + 54 + h < height - 16 else at[1] - h - 20
        inputs.append(caption)
        graph.append(f"[{base}][{index}]overlay=x={x}:y={y}:enable='between(t,{t:.3f},{t + CAPTION_SECS:.3f})'[k{n}]")
        base, index = f"k{n}", index + 1
    graph.append(f"[{base}]null[out]")
    print(json.dumps({"inputs": inputs, "graph": ";".join(graph)}))


if __name__ == "__main__":
    main()
