#!/usr/bin/env python3
"""A made-up `pi --mode rpc` for the demo home: enough of pi's JSONL on stdio for the conversation view to start, list a
model, and answer each message with one short made-up turn. A message that contains "questions" asks three questions in
one `ktrl ask` (the real `ktrl` of the demo home, so the real card shows), and one that contains "stack" asks the same
three as three asks at once, the way an agent did before an ask took several. "later" asks two that do not block (`--wait 0`) and ends
the turn, so their answers come later as messages. "serve" starts two background shells the way
a pi extension reports them (docs, "Report background shells"): a preview server that runs until `/shells kill`, and a
build that fails. Unknown commands get an empty success."""

import json
import os
import subprocess
import sys
import tempfile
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


def late_ask(question):
    shown, line, stdin = one_ask(question)
    return shown + " --wait 0", line + ["--wait", "0"], stdin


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


SHELLS = [
    ("bun run dev --port 5173", "$ vite\n\n  VITE v6.2.0  ready in 412 ms\n\n  ➜  Local:   http://localhost:5173/\n  ➜  Network: use --host to expose\n", None),
    ("bun run build", "$ tsc && vite build\nsrc/routes/login.ts(12,7): error TS2322: Type 'string' is not assignable to type 'number'.\n", 1),
]
JOBS = {}


def end_shell(job, status, exit_code):
    path, started = JOBS.pop(job)
    ended = {"id": job, "status": status, "path": path, "exitCode": exit_code, "startedAt": started, "endedAt": now()}
    out({"type": "message_end", "message": {"role": "custom", "customType": "shell-completion", "content": f"{job} {status}", "display": True, "details": {"jobs": [ended]}, "timestamp": now()}})
    show_status()


def show_status():
    out({"type": "extension_ui_request", "id": uuid.uuid4().hex, "method": "setStatus", "statusKey": "background-shell", "statusText": f"shells ({len(JOBS)})" if JOBS else None})


def serve():
    folder = tempfile.mkdtemp(prefix="demo-shells-")
    for index, (command, output, exit_code) in enumerate(SHELLS, 1):
        job, path, started = f"shell-{index}", os.path.join(folder, f"shell-{index}.log"), now()
        with open(path, "w") as f:
            f.write(output)
        JOBS[job] = (path, started)
        show_status()
        call = {"type": "toolCall", "id": "call-" + uuid.uuid4().hex[:8], "name": "bash", "arguments": {"command": command, "background": True}}
        result = {"content": [{"type": "text", "text": f"Command continues in the background as {job}."}], "details": {"jobId": job, "status": "running", "fullOutputPath": path, "startedAt": started}}
        out({"type": "message_end", "message": {"role": "assistant", "content": [call], "stopReason": "toolUse", "timestamp": now()}})
        out({"type": "tool_execution_start", "toolCallId": call["id"], "toolName": "bash", "args": call["arguments"]})
        out({"type": "tool_execution_end", "toolCallId": call["id"], "toolName": "bash", "result": result, "isError": False})
        out({"type": "message_end", "message": {"role": "toolResult", "toolCallId": call["id"], "toolName": "bash", "isError": False, "timestamp": now(), **result}})
        if exit_code is not None:
            time.sleep(1.4)
            end_shell(job, "failed", exit_code)
    say("The preview server runs at http://localhost:5173/ and the build failed on a type error in `login.ts`.")


def turn(text):
    out({"type": "agent_start"})
    out({"type": "turn_start"})
    lowered = text.lower()
    asks = [batched_ask(QUESTIONS)] if "questions" in lowered else [one_ask(q) for q in QUESTIONS] if "stack" in lowered else []
    asks_later = "later" in lowered
    if asks_later:
        asks = [late_ask(QUESTIONS[0]), late_ask(QUESTIONS[2])]
    if text.startswith("Late answer to "):
        say("Got it. The limiter keeps its counters where you want them.")
    elif asks:
        calls = [{"type": "toolCall", "id": "call-" + uuid.uuid4().hex[:8], "name": "bash", "arguments": {"command": shown}} for shown, _, _ in asks]
        out({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "Two things you can settle while I write the limiter." if asks_later else "Three things to settle before I write the limiter."}] + calls, "stopReason": "toolUse", "timestamp": now()}})
        # pi runs the tool calls of one message at the same time.
        workers = [threading.Thread(target=run_tool, args=(call, argv, stdin)) for call, (_, argv, stdin) in zip(calls, asks)]
        for worker in workers:
            worker.start()
        for worker in workers:
            worker.join()
        out({"type": "turn_end"})
        say("The limiter works with counters in memory for now. I change it when you answer." if asks_later else "Thanks. I will build the limiter that way.")
    elif "serve" in lowered:
        serve()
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
        return {"commands": [{"name": "shells", "description": "Show or stop background shells", "source": "extension"}]}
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
    message = record.get("message", "")
    if command == "prompt" and message.startswith("/shells kill "):
        end_shell(message.split()[-1], "killed", 143)
    elif command == "prompt":
        threading.Thread(target=turn, args=(message,), daemon=True).start()
    elif command == "abort":
        for child in RUNNING:
            if child.poll() is None:
                child.terminate()
