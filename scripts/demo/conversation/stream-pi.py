#!/usr/bin/env python3
"""A made-up `pi --mode rpc` for the demo home: enough of pi's JSONL on stdio for the conversation view to start, list a
model, and answer each message with one short made-up turn. A message that contains "questions" asks three questions in
one `ktrl ask` (the real `ktrl` of the demo home, so the real card shows), and one that contains "stack" asks the same
three as three asks at once, the way an agent did before an ask took several. Unknown commands get an empty success."""

import json
import subprocess
import sys
import threading
import time
import uuid

LOCK = threading.Lock()
RUNNING = []

QUESTIONS = [
    {"question": "How should the rate limiter store its counters?", "header": "Storage", "options": [
        {"label": "Redis", "description": "shared by every instance"},
        {"label": "In memory", "description": "fastest, lost on a restart"},
        {"label": "Postgres", "description": "one service less to run"}]},
    {"question": "Which routes should count toward the limit?", "header": "Scope", "multi": True, "options": [
        {"label": "Login"}, {"label": "Password reset"}, {"label": "Search"}, {"label": "Uploads"}]},
    {"question": "Ship it behind a flag?", "header": "Rollout", "other": False, "options": [
        {"label": "Yes", "description": "off until the dashboards look right"}, {"label": "No"}]},
]


def out(message):
    with LOCK:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()


def now():
    return int(time.time() * 1000)


def one_ask(question):
    line = ["ktrl", "ask", "create", question["question"], "--header", question["header"]]
    for option in question["options"]:
        line += ["--option", option["label"] + ("::" + option["description"] if option.get("description") else "")]
    if question.get("multi"):
        line.append("--multi")
    if question.get("other") is False:
        line += ["--other", "false"]
    return " ".join(json.dumps(part) if " " in part or ":" in part or "?" in part else part for part in line), line, None


def batched_ask(questions):
    body = json.dumps({"questions": questions}, indent=2)
    return "ktrl ask create --input - <<'EOF'\n" + body + "\nEOF", ["ktrl", "ask", "create", "--input", "-"], body


def run_tool(call, argv, stdin):
    out({"type": "tool_execution_start", "toolCallId": call["id"], "toolName": "bash", "args": call["arguments"]})
    try:
        child = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        RUNNING.append(child)
        text, _ = child.communicate(stdin)
        failed = child.returncode != 0
    except OSError as error:
        text, failed = str(error), True
    text = text.strip() or "(no output)"
    out({"type": "tool_execution_end", "toolCallId": call["id"], "toolName": "bash", "result": {"content": [{"type": "text", "text": text}]}, "isError": failed})
    out({"type": "message_end", "message": {"role": "toolResult", "toolCallId": call["id"], "toolName": "bash", "content": [{"type": "text", "text": text}], "isError": failed, "timestamp": now()}})


def say(text):
    out({"type": "message_start", "message": {"role": "assistant", "content": [], "stopReason": "pending", "timestamp": now()}})
    out({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": text}], "stopReason": "stop", "timestamp": now()}})


def turn(text):
    out({"type": "agent_start"})
    out({"type": "turn_start"})
    lowered = text.lower()
    asks = [batched_ask(QUESTIONS)] if "questions" in lowered else [one_ask(q) for q in QUESTIONS] if "stack" in lowered else []
    if asks:
        calls = [{"type": "toolCall", "id": "call-" + uuid.uuid4().hex[:8], "name": "bash", "arguments": {"command": shown}} for shown, _, _ in asks]
        out({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "Three things to settle before I write the limiter."}] + calls, "stopReason": "toolUse", "timestamp": now()}})
        # pi runs the tool calls of one message at the same time.
        workers = [threading.Thread(target=run_tool, args=(call, argv, stdin)) for call, (_, argv, stdin) in zip(calls, asks)]
        for worker in workers:
            worker.start()
        for worker in workers:
            worker.join()
        out({"type": "turn_end"})
        say("Thanks. I will build the limiter that way.")
    else:
        say(f"Done: {text.strip()[:60]}")
    out({"type": "agent_end", "messages": []})
    out({"type": "agent_settled", "aborted": False})


def data(command):
    if command == "get_state":
        return {"model": {"provider": "demo", "id": "pi-demo"}, "thinkingLevel": "medium"}
    if command == "get_available_models":
        return {"models": [{"provider": "demo", "id": "pi-demo", "name": "Pi Demo", "reasoning": True}]}
    if command == "get_commands":
        return {"commands": []}
    if command == "get_session_stats":
        return {"contextUsage": {"tokens": 6200, "contextWindow": 200000, "percent": 3}}
    if command == "prompt":
        return {"disposition": "started"}
    return {}


for line in sys.stdin:
    try:
        record = json.loads(line)
    except ValueError:
        continue
    command = record.get("type")
    if command is None or command == "extension_ui_response":
        continue
    out({"id": record.get("id"), "type": "response", "command": command, "success": True, "data": data(command)})
    if command == "prompt":
        threading.Thread(target=turn, args=(record.get("message", ""),), daemon=True).start()
    elif command == "abort":
        for child in RUNNING:
            if child.poll() is None:
                child.terminate()
