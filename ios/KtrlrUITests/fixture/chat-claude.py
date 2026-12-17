#!/usr/bin/env python3
"""A made-up claude for ChatUITests: speaks claude's stream-json mode and never calls a model.

The words of a message pick its turn: "alias" edits a file with a long diff, runs the tests and answers; "clean up" asks to run a
command; "check everything" reads a file and runs a command that goes on until it is interrupted; "crash" ends the process before it
answers, once per folder this file is in. Any other message gets one line.
"""
import json
import pathlib
import sys
import uuid


def out(record):
    sys.stdout.write(json.dumps(record) + "\n")
    sys.stdout.flush()


args = sys.argv[1:]
session_id = next((args[i + 1] for i, a in enumerate(args[:-1]) if a in ("--session-id", "--resume")), str(uuid.uuid4()))


def say(block):
    out({"type": "assistant", "session_id": session_id, "message": {"id": f"msg_{uuid.uuid4().hex[:12]}", "model": "claude-opus-demo", "content": [block]}})


def call(tool, name, given):
    say({"type": "tool_use", "id": tool, "name": name, "input": given})


def answered(tool, words, failed=False):
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": words, "is_error": failed}]}})


def finish(words):
    if words:
        say({"type": "text", "text": words})
    out({"type": "result", "subtype": "success", "is_error": False, "result": words, "session_id": session_id})


INDEX = "\n".join(["pub struct AliasIndex {"] + [f"    // {n}: the pantry names that share alias group {n}" for n in range(1, 56)] + ["}"])
BUILD = {"command": "rm -rf build"}


CRASHED = pathlib.Path(__file__).with_name("crashed")


def turn(text):
    if "crash" in text and not CRASHED.exists():
        CRASHED.touch()
        sys.exit(1)
    if "alias" in text:
        call("toolu_edit", "Edit", {"file_path": "crates/search/src/alias.rs", "old_string": "", "new_string": INDEX})
        answered("toolu_edit", "updated")
        call("toolu_bash", "Bash", {"command": "cargo test -p pantry-search"})
        answered("toolu_bash", "running 41 tests\ntest result: ok. 41 passed; 0 failed")
        call("toolu_lint", "Bash", {"command": "cargo clippy -p pantry-search"})
        answered("toolu_lint", "error: unused variable: `shelf`", failed=True)
        finish("Migration and model are in. `scallion` now finds green onion.")
    elif "clean up" in text:
        call("toolu_clean", "Bash", BUILD)
        out({"type": "control_request", "request_id": "clean-1", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": BUILD, "tool_use_id": "toolu_clean"}})
    elif "check everything" in text:
        call("toolu_read", "Read", {"file_path": "web/pantry/SearchRow.tsx"})
        answered("toolu_read", "export function SearchRow() {}")
        call("toolu_slow", "Bash", {"command": "cargo clippy --workspace"})
    else:
        finish("Got it. I will look at that now.")


out({"type": "system", "subtype": "init", "session_id": session_id, "permissionMode": "default", "model": "claude-opus-demo"})
for line in sys.stdin:
    record = json.loads(line)
    if record.get("type") == "control_request":
        out({"type": "control_response", "response": {"subtype": "success", "request_id": record.get("request_id"), "response": {}}})
        if record.get("request", {}).get("subtype") == "interrupt":
            answered("toolu_slow", "[Request interrupted by user for tool use]", failed=True)
            out({"type": "user", "session_id": session_id, "uuid": str(uuid.uuid4()), "message": {"role": "user", "content": "[Request interrupted by user]"}})
            finish("")
    elif record.get("type") == "control_response":
        answered("toolu_clean", "")
        finish("Build folder is gone.")
    elif record.get("type") == "user":
        turn(json.dumps(record["message"]))
