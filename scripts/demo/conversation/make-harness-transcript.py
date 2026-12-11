#!/usr/bin/env python3
"""Writes a made-up claude transcript with harness messages and images, for conversation-view screenshots:
a pasted screenshot with its source record, a background task that failed, Stop hook feedback, a message
from another session, a pasted block, an image a tool read and a pasted path to a file that is gone.
The images are drawn here (flat boxes), so nothing in it is real.

    make-harness-transcript.py <out.jsonl> <pictures folder>

The pictures folder gets the screenshot file the transcript names as its source.
"""
import base64
import json
import os
import struct
import sys
import uuid
import zlib

out, pictures = sys.argv[1], sys.argv[2]
os.makedirs(pictures, exist_ok=True)


def png(width, height, boxes, background):
    """A PNG of `background` with each (x, y, w, h, rgb) box drawn on it."""
    rows = []
    for y in range(height):
        row = bytearray([0])
        for x in range(width):
            colour = background
            for bx, by, bw, bh, rgb in boxes:
                if bx <= x < bx + bw and by <= y < by + bh:
                    colour = rgb
            row += bytes(colour)
        rows.append(bytes(row))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(b"".join(rows), 9)) + chunk(b"IEND", b"")


# A login form with a red error banner, and a chart of request counts.
form = png(480, 300, [(140, 40, 200, 220, (248, 248, 250)), (160, 70, 160, 22, (225, 228, 235)), (160, 110, 160, 22, (225, 228, 235)), (160, 150, 160, 26, (88, 101, 242)), (160, 196, 160, 36, (235, 87, 87))], (34, 36, 46))
chart = png(420, 240, [(40 + i * 46, 200 - h, 30, h, (88, 181, 160)) for i, h in enumerate([40, 70, 55, 120, 160, 90, 30, 140])] + [(30, 200, 370, 2, (150, 150, 160))], (28, 30, 38))
shot_path = os.path.join(pictures, "login-error.png")
with open(shot_path, "wb") as f:
    f.write(form)

lines = []
n = 0


def uid():
    global n
    n += 1
    return str(uuid.UUID(int=0x5000 + n))


def record(**fields):
    fields.setdefault("uuid", uid())
    lines.append(fields)
    return fields["uuid"]


def image_block(data):
    return {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64.b64encode(data).decode()}}


pasted = record(type="user", origin={"kind": "human"}, imagePasteIds=[1], message={"role": "user", "content": [{"type": "text", "text": "[Image #1] the login page shows this after five tries. Is the 429 handled?"}, image_block(form)]})
record(type="user", isMeta=True, parentUuid=pasted, message={"role": "user", "content": [{"type": "text", "text": f"[Image: source: {shot_path}]"}]})
record(type="assistant", message={"id": "msg_h1", "role": "assistant", "content": [{"type": "text", "text": "The banner is the client's generic error. I'll check what the form does with a `429`, and run the e2e suite in the background."}]})
record(type="assistant", message={"id": "msg_h1", "role": "assistant", "content": [{"type": "tool_use", "id": "toolu_h1", "name": "Bash", "input": {"command": "bun run e2e", "description": "Run the e2e suite", "run_in_background": True}}]})
record(type="user", message={"role": "user", "content": [{"tool_use_id": "toolu_h1", "type": "tool_result", "content": "Command running in background with ID: e2e1"}]})
record(type="user", origin={"kind": "task-notification"}, message={"role": "user", "content": "<task-notification>\n<task-id>e2e1</task-id>\n<tool-use-id>toolu_h1</tool-use-id>\n<output-file>/tmp/demo/tasks/e2e1.output</output-file>\n<status>failed</status>\n<summary>Background command \"Run the e2e suite\" failed with exit code 1</summary>\n</task-notification>"})
record(type="assistant", message={"id": "msg_h2", "role": "assistant", "content": [{"type": "tool_use", "id": "toolu_h2", "name": "Read", "input": {"file_path": "test/e2e/__screenshots__/requests.png"}}]})
record(type="user", message={"role": "user", "content": [{"tool_use_id": "toolu_h2", "type": "tool_result", "content": [image_block(chart)]}]})
record(type="assistant", message={"id": "msg_h3", "role": "assistant", "content": [{"type": "text", "text": "The e2e run failed on the same case: the form shows the generic banner because it only reads `401`. I'll map `429` to *Too many attempts, try again in N seconds* using `Retry-After`."}]})
record(type="attachment", attachment={"type": "queued_command", "prompt": "<cross-session-message from=\"uds:/tmp/demo.sock\" from-name=\"web-review\">\nPlease keep the copy under 60 characters.\n</cross-session-message>", "commandMode": "prompt", "origin": {"kind": "peer"}})
record(type="user", isMeta=True, message={"role": "user", "content": "Stop hook feedback:\n[Run bun run lint before you stop.]"})
# An asyncRewake Stop hook that woke the agent, as claude files it: a task notification whose reminder calls the hook's
# exit 2 a "blocking error". The view draws it as a quiet wake row.
record(type="user", origin={"kind": "task-notification", "producer": "session-task"}, promptSource="system", message={"role": "user", "content": "<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": watch: something changed.\nweb-pricing: busy -> ready\n\n</system-reminder>"})
record(type="user", origin={"kind": "human"}, message={"role": "user", "content": "Use this copy:\n<pasted_content id=\"a1f3\">\nToo many attempts.\nTry again in {seconds} seconds.\n</pasted_content>"})
record(type="user", origin={"kind": "human"}, message={"role": "user", "content": "/tmp/demo/old-mockup.png"})
record(type="assistant", message={"id": "msg_h4", "role": "assistant", "content": [{"type": "text", "text": "That mockup file is gone, so I used the copy you pasted. The banner now reads it with the seconds from `Retry-After`."}]})

with open(out, "w") as f:
    for line in lines:
        f.write(json.dumps(line) + "\n")
