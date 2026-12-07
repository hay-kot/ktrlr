#!/usr/bin/env python3
"""A made-up claude for the demo home's conversation view: speaks claude's stream-json mode
(`-p --input-format stream-json --output-format stream-json --include-partial-messages`) and
answers every message with the same turn, streamed with delays the way claude streams one: a
thought, a Bash call whose input arrives in pieces, its result, then a Markdown answer word by
word. Nothing in it is real, and it never calls a model.

    stream-claude.py [claude's flags]     (reads JSONL on stdin, writes JSONL on stdout)

DEMO_STREAM_SPEED scales every delay (default 1; 0.2 for a quick run).
"""
import json
import os
import sys
import time
import uuid

SPEED = float(os.environ.get("DEMO_STREAM_SPEED", "1"))


def out(record):
    sys.stdout.write(json.dumps(record) + "\n")
    sys.stdout.flush()


def wait(seconds):
    time.sleep(seconds * SPEED)


def event(event):
    out({"type": "stream_event", "event": event})


def stream_block(index, kind, pieces, delay, field, delta_type):
    event({"type": "content_block_start", "index": index, "content_block": {"type": kind, field: ""}})
    for piece in pieces:
        wait(delay)
        event({"type": "content_block_delta", "index": index, "delta": {"type": delta_type, field: piece}})
    event({"type": "content_block_stop", "index": index})


THOUGHT = "The login route has no limit on attempts. I'll check the route and the tests before I add one.".split(" ")
COMMAND = "bun test test/login.test.ts"
OUTPUT = "test/login.test.ts:\n(pass) logs in with the right password\n(pass) refuses a wrong password\n(pass) answers 429 on the sixth attempt\n\n 3 pass\n 0 fail"
ANSWER = (
    "The tests pass. `POST /login` now allows **5 attempts per minute** per address, then answers `429` "
    "with a `Retry-After` header.\n\n- `src/middleware/rate-limit.ts`: the limiter\n- `test/login.test.ts`: a test for the sixth attempt"
).split(" ")


def turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    wait(0.6)
    stream_block(0, "thinking", [w + " " for w in THOUGHT], 0.12, "thinking", "thinking_delta")
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "thinking", "thinking": " ".join(THOUGHT)}]}})
    tool = f"toolu_{uuid.uuid4().hex[:12]}"
    raw = json.dumps({"command": COMMAND, "description": "Run the login tests"})
    event({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": tool, "name": "Bash", "input": {}}})
    for at in range(0, len(raw), 9):
        wait(0.08)
        event({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": raw[at:at + 9]}})
    event({"type": "content_block_stop", "index": 1})
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": tool, "name": "Bash", "input": json.loads(raw)}]}})
    wait(2.5)
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": OUTPUT, "is_error": False}]}})
    answer = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": answer}})
    wait(0.5)
    stream_block(0, "text", [w + " " for w in ANSWER], 0.07, "text", "text_delta")
    out({"type": "assistant", "session_id": session_id, "message": {"id": answer, "content": [{"type": "text", "text": " ".join(ANSWER)}]}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": " ".join(ANSWER), "session_id": session_id})


def main():
    args = sys.argv[1:]
    session_id = next((args[i + 1] for i, a in enumerate(args[:-1]) if a in ("--session-id", "--resume")), str(uuid.uuid4()))
    out({"type": "system", "subtype": "init", "session_id": session_id})
    for line in sys.stdin:
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if record.get("type") == "user":
            turn(session_id)
        elif record.get("type") == "control_request":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": record.get("request_id")}})


if __name__ == "__main__":
    main()
