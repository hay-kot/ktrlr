#!/usr/bin/env python3
"""A made-up claude for ChatScrollUITests: speaks claude's stream-json mode and never calls a model.

A message that contains "history" gets one long answer at once. Any other message gets an answer that streams a line at a time for
about 40 seconds and ends with "That was the last line."
"""
import json
import sys
import time
import uuid


def out(record):
    sys.stdout.write(json.dumps(record) + "\n")
    sys.stdout.flush()


def answer(session_id, pieces, delay):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    out({"type": "stream_event", "event": {"type": "message_start", "message": {"id": message}}})
    out({"type": "stream_event", "event": {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}})
    for piece in pieces:
        time.sleep(delay)
        out({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": piece}}})
    out({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
    text = "".join(pieces)
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "model": "claude-opus-demo", "content": [{"type": "text", "text": text}]}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": text, "session_id": session_id})


def main():
    args = sys.argv[1:]
    session_id = next((args[i + 1] for i, a in enumerate(args[:-1]) if a in ("--session-id", "--resume")), str(uuid.uuid4()))
    out({"type": "system", "subtype": "init", "session_id": session_id, "permissionMode": "default", "model": "claude-opus-demo"})
    for line in sys.stdin:
        record = json.loads(line)
        if record.get("type") == "control_request":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": record.get("request_id"), "response": {}}})
        elif record.get("type") == "user":
            if "history" in json.dumps(record["message"]):
                lines = [f"Step {n}: read the pantry catalog, compare it with the shelf, and write down what is missing.\n\n" for n in range(1, 241)]
                answer(session_id, lines + ["The history ends here."], 0)
            else:
                lines = [f"Line {n} of the live answer.\n\n" for n in range(1, 201)]
                answer(session_id, lines + ["That was the last line."], 0.2)


main()
