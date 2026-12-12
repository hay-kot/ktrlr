#!/usr/bin/env python3
"""A made-up claude for the demo home's conversation view: speaks claude's stream-json mode
(`-p --input-format stream-json --output-format stream-json --include-partial-messages`) and
answers every message with the same turn, streamed with delays the way claude streams one: a
thought, a Bash call whose input arrives in pieces, its result, then a Markdown answer word by
word. Nothing in it is real, and it never calls a model.

    stream-claude.py [claude's flags]     (reads JSONL on stdin, writes JSONL on stdout)

A message that names a skill ("use the release-notes skill") gets a Skill call: its result, then
the skill's Markdown as claude streams it (a `user` record with `isSynthetic`). A typed
`/release-notes` gets only the answer, as claude streams nothing for the skill it loads.

A message that contains "ask" gets a question instead: an AskUserQuestion call that waits on the
person's answer (a can_use_tool control request), then a short reply that names the answer. A
message that contains "questions" asks three at once (`MORE_QUESTIONS`), the last one multi-select,
and one that contains "wordy" asks a long question with long option descriptions (`WORDY_QUESTIONS`).

A message that contains "plan" gets a turn that first writes a todo list (a TodoWrite call) and runs
one subagent (a Task call), each with its result, then answers. The conversation rail's Plan and
Subagents sections draw from them.

A message that contains "background" starts two subagents in the background, as claude 2.1.341 does
(`task_started` with `is_backgrounded`, an at-once "Async agent launched" result, the subagent's own
calls with `parent_tool_use_id`), runs one more in the foreground, and ends its turn while the two
still run. "finish" ends them (`task_notification`) and answers in a turn of its own, as claude does
when a background subagent ends. "fail" runs a subagent whose call fails.

A message that contains "propose" gets a plan to approve: an ExitPlanMode call that waits on the
person (a can_use_tool control request), which the view draws as a Plan card. Approved, the turn goes
on as "background" does, with subagents that build the plan: two start in the background and one runs in
the foreground.

A message that contains "summary" gets only a Markdown answer with nested headings, bold, inline
code and a link.

A message that contains "serve" starts two shells in the background, as claude 2.1.346 does (`task_started`
with `task_type` `local_bash`, a launch result with `backgroundTaskId` and `backgroundOutputPath`): a preview server
that keeps running and prints its address, and a build that fails with exit code 1 (`task_notification`). A
`stop_task` control request stops the server.

A message that contains "long" gets a turn whose Bash output and new file run to hundreds of lines,
so the cards show their clipped previews and their capped scroll boxes.

DEMO_STREAM_SPEED scales every delay (default 1; 0.2 for a quick run).
"""
import json
import os
import sys
import tempfile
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
EDIT = {
    "file_path": "src/routes/login.ts",
    "old_string": 'import { Router } from "express";\nimport { verify } from "../auth";\n\nexport const login = Router();\n\nlogin.post("/login", async (req, res) => {',
    "new_string": 'import { Router } from "express";\nimport { verify } from "../auth";\nimport { rateLimit } from "../middleware/rate-limit";\n\nexport const login = Router();\n\nlogin.post("/login", rateLimit(5, 60_000), async (req, res) => {',
}
COMMAND = "bun test test/login.test.ts"
OUTPUT = "test/login.test.ts:\n(pass) logs in with the right password\n(pass) refuses a wrong password\n(pass) answers 429 on the sixth attempt\n\n 3 pass\n 0 fail"
ANSWER = (
    "The tests pass. `POST /login` now allows **5 attempts per minute** per address, then answers `429` "
    "with a `Retry-After` header.\n\n- `src/middleware/rate-limit.ts`: the limiter\n- `test/login.test.ts`: a test for the sixth attempt"
).split(" ")


# The context each answer reports, growing turn by turn as claude's does: the prompt tokens of the main thread's last
# call on its assistant records, and the model's window in the result's `modelUsage`.
context_tokens = [31400]
WINDOW = 200000


def usage():
    context_tokens[0] += 6800
    return {"input_tokens": 4, "cache_creation_input_tokens": 2200, "cache_read_input_tokens": context_tokens[0] - 2204, "output_tokens": 120}


def result(session_id, text):
    out({"type": "result", "subtype": "success", "is_error": False, "result": text, "session_id": session_id, "modelUsage": {"claude-opus-demo": {"contextWindow": WINDOW}}})


def turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    wait(0.6)
    stream_block(0, "thinking", [w + " " for w in THOUGHT], 0.12, "thinking", "thinking_delta")
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "thinking", "thinking": " ".join(THOUGHT)}]}})
    edit = f"toolu_{uuid.uuid4().hex[:12]}"
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": edit, "name": "Edit", "input": EDIT}]}})
    wait(0.8)
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": edit, "content": "The file src/routes/login.ts has been updated.", "is_error": False}]}})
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
    out({"type": "assistant", "session_id": session_id, "message": {"id": answer, "model": "claude-opus-demo", "usage": usage(), "content": [{"type": "text", "text": " ".join(ANSWER)}]}})
    result(session_id, " ".join(ANSWER))


SKILL_BODY = """Base directory for this skill: /home/demo/code/api/.claude/skills/release-notes

# Release notes

Draft the notes for the next release from the commits since the last tag.

1. List the commits: `git log --oneline $(git describe --tags --abbrev=0)..HEAD`.
2. Group them under **Features**, **Fixes** and **Improvements**.
3. Write one plain sentence per change, for people who use the app.

Leave out chores and merge commits."""
# Headings h2 to h4 with bold, inline code and a link: the reply the Markdown screenshots show.
SUMMARY = (
    "## Summary\n\nI fixed the rename race. A rename that meets a delete now **keeps the file under its new name** "
    "instead of losing it.\n\n### What changed\n\n- **`store.rs`:** `apply` checks for a pending rename before a delete.\n"
    "- **Inbox:** a kept file raises one item, linked to [the doc](https://example.com/sync).\n\n#### Tests\n\n"
    "**3 new tests** cover rename then delete, delete then rename, and two renames. All pass.\n\n#### Not done\n\n"
    "Offline edits still take the **later clock**. That needs the conflict-copy change from the proposal."
).split(" ")

NOTES = "Here are the notes for **v0.4.0**:\n\n### Fixes\n\n- Logins answer `429` after five failed attempts in a minute.".split(" ")


def answer_with(session_id, words):
    answer = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": answer}})
    wait(0.5)
    stream_block(0, "text", [w + " " for w in words], 0.07, "text", "text_delta")
    out({"type": "assistant", "session_id": session_id, "message": {"id": answer, "model": "claude-opus-demo", "usage": usage(), "content": [{"type": "text", "text": " ".join(words)}]}})
    result(session_id, " ".join(words))


def skill_turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    tool = f"toolu_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": tool, "name": "Skill", "input": {"skill": "release-notes", "args": "v0.4.0"}}]}})
    wait(0.4)
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": "Launching skill: release-notes"}]}})
    out({"type": "user", "session_id": session_id, "uuid": str(uuid.uuid4()), "isSynthetic": True, "message": {"role": "user", "content": [{"type": "text", "text": SKILL_BODY}]}})
    answer_with(session_id, NOTES)


TODOS = [
    {"content": "Read the config loader", "status": "completed", "activeForm": "Reading the config loader"},
    {"content": "Add the rate limit setting", "status": "completed", "activeForm": "Adding the rate limit setting"},
    {"content": "Wire the limiter into the login route", "status": "in_progress", "activeForm": "Wiring the limiter into the login route"},
    {"content": "Write the tests", "status": "pending", "activeForm": "Writing the tests"},
]
SUBAGENT = {
    "description": "Find the config loader",
    "subagent_type": "Explore",
    "prompt": "Find where the app loads its config and name the file and the function.",
}
PLAN_ANSWER = "The plan has four steps. The first two are done and I am wiring the limiter into the login route now.".split(" ")


def tool_call(session_id, message, name, tool_input, result, pause):
    tool = f"toolu_{uuid.uuid4().hex[:12]}"
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": tool, "name": name, "input": tool_input}]}})
    wait(pause)
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": result, "is_error": False}]}})


LONG_OUTPUT = "\n".join(f"  ok {n:3} - login limiter case {n}" for n in range(1, 181)) + "\n\n180 passed in 4.2s"
LONG_FILE = "\n".join([f"export const LIMIT_{n} = {{ path: '/api/v1/route-{n}', perMinute: {5 + n % 7} }};" for n in range(1, 121)])
LONG_ANSWER = "All 180 limiter cases pass, and src/limits.ts lists a limit for every API route.".split(" ")


def long_turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    tool_call(session_id, message, "Bash", {"command": "npm test -- limiter", "description": "Run the limiter tests"}, LONG_OUTPUT, 1.0)
    tool_call(session_id, message, "Write", {"file_path": "src/limits.ts", "content": LONG_FILE}, "File created successfully at: src/limits.ts", 0.5)
    answer_with(session_id, LONG_ANSWER)


def plan_turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    wait(0.4)
    tool_call(session_id, message, "TodoWrite", {"todos": TODOS}, "Todos have been modified successfully.", 0.4)
    tool_call(session_id, message, "Task", SUBAGENT, "The config loads in `src/config.ts`, in `loadConfig()`.", 1.5)
    answer_with(session_id, PLAN_ANSWER)


BACKGROUND = [
    ({"description": "Watch the deploy", "subagent_type": "general-purpose", "prompt": "Watch the rollout and report when it settles.", "run_in_background": True},
     ("Bash", {"command": "kubectl rollout status deploy/api --watch", "description": "Watch the api rollout"})),
    ({"description": "Find the rate limiter", "subagent_type": "Explore", "prompt": "Find where requests get rate limited.", "run_in_background": True},
     ("Grep", {"pattern": "rateLimit", "path": "src/"})),
]
FOREGROUND = {"description": "Read the retry docs", "subagent_type": "Explore", "prompt": "Summarise docs/retry.md."}
running_in_background = []


BUILD = [
    ({"description": "Add the limiter middleware", "subagent_type": "general-purpose", "prompt": "Add src/middleware/rate-limit.ts as the plan says.", "run_in_background": True},
     ("Write", {"file_path": "src/middleware/rate-limit.ts", "content": "export function rateLimit() {}\n"})),
    ({"description": "Write the limit tests", "subagent_type": "general-purpose", "prompt": "Test the limit, the reset and the Retry-After header.", "run_in_background": True},
     ("Write", {"file_path": "test/rate-limit.test.ts", "content": "test('limit', () => {})\n"})),
]
BUILD_ANSWER = "Two subagents build it in the background: one adds the middleware, one writes the tests. I will report when both finish."


def background_turn(session_id, agents=BACKGROUND, answer="Two subagents run in the background: one watches the deploy, one looks for the limiter."):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    for task_input, (tool, tool_input) in agents:
        call = f"toolu_{uuid.uuid4().hex[:12]}"
        out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": call, "name": "Agent", "input": task_input}]}})
        out({"type": "system", "subtype": "task_started", "task_id": call, "tool_use_id": call, "description": task_input["description"], "is_backgrounded": True, "task_type": "local_agent", "session_id": session_id})
        out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}})
        inner = f"toolu_{uuid.uuid4().hex[:12]}"
        out({"type": "assistant", "session_id": session_id, "parent_tool_use_id": call, "message": {"id": f"msg_{uuid.uuid4().hex[:12]}", "content": [{"type": "tool_use", "id": inner, "name": tool, "input": tool_input}]}})
        out({"type": "system", "subtype": "task_progress", "task_id": call, "tool_use_id": call, "usage": {"total_tokens": 17790 + 4400 * len(running_in_background), "tool_uses": 1}, "session_id": session_id})
        running_in_background.append(call)
        wait(0.3)
    tool_call(session_id, message, "Agent", FOREGROUND, "Retries back off 2x up to 30s.", 1.0)
    answer_with(session_id, answer.split(" "))


def finish_background(session_id):
    for call in running_in_background:
        out({"type": "system", "subtype": "task_notification", "task_id": call, "tool_use_id": call, "status": "completed", "summary": "Done.", "usage": {"total_tokens": 31200, "tool_uses": 4}, "session_id": session_id})
    running_in_background.clear()
    out({"type": "system", "subtype": "init", "session_id": session_id, "permissionMode": "default", "model": "claude-opus-5"})
    answer_with(session_id, "Both background subagents finished: the rollout settled and the limiter is in src/middleware/rate-limit.ts.".split(" "))


SHELLS = [
    ({"command": "bun run dev --port 5173", "description": "Start the preview server", "run_in_background": True},
     "$ vite\n\n  VITE v6.2.0  ready in 412 ms\n\n  ➜  Local:   http://localhost:5173/\n  ➜  Network: use --host to expose\n\n10:42:07 [vite] page reload src/routes/login.ts\n10:42:31 [vite] hmr update /src/App.tsx", None),
    ({"command": "bun run build", "description": "Build the app", "run_in_background": True},
     "$ tsc && vite build\nsrc/routes/login.ts(12,7): error TS2322: Type 'string' is not assignable to type 'number'.\nerror: script \"build\" exited with code 1", 1),
]
running_shells = {}


def shells_turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    folder = tempfile.mkdtemp(prefix="demo-tasks-")
    ended = []
    for tool_input, output, exit_code in SHELLS:
        call = f"toolu_{uuid.uuid4().hex[:12]}"
        task = f"b{uuid.uuid4().hex[:8]}"
        path = os.path.join(folder, f"{task}.output")
        with open(path, "w") as f:
            f.write(output + "\n")
        out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": call, "name": "Bash", "input": tool_input}]}})
        out({"type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": call, "description": tool_input["description"], "is_backgrounded": True, "task_type": "local_bash", "session_id": session_id})
        out({"type": "user", "session_id": session_id, "tool_use_result": {"backgroundTaskId": task, "backgroundOutputPath": path}, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": f"Command running in background with ID: {task}. Output is being written to: {path}."}]}})
        if exit_code is None:
            running_shells[task] = (call, tool_input["description"], path, time.time())
        else:
            ended.append((task, call, tool_input["description"], path, exit_code))
        wait(0.3)
    for task, call, description, path, exit_code in ended:
        wait(1.0)
        out({"type": "system", "subtype": "task_notification", "task_id": task, "tool_use_id": call, "status": "failed", "output_file": path, "summary": f'Background command "{description}" failed with exit code {exit_code}', "duration_ms": 1400, "session_id": session_id})
    answer_with(session_id, "The preview server runs at http://localhost:5173/ and the build failed on a type error in `login.ts`.".split(" "))


def stop_shell(session_id, task):
    call, description, path, started = running_shells.pop(task, (None, "", "", time.time()))
    if call:
        out({"type": "system", "subtype": "task_updated", "task_id": task, "patch": {"status": "killed"}, "session_id": session_id})
        out({"type": "system", "subtype": "task_notification", "task_id": task, "tool_use_id": call, "status": "stopped", "output_file": path, "summary": description, "duration_ms": int((time.time() - started) * 1000), "session_id": session_id})


def fail_turn(session_id):
    message = f"msg_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    call = f"toolu_{uuid.uuid4().hex[:12]}"
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": call, "name": "Agent", "input": {"description": "Check the login tests", "subagent_type": "general-purpose", "prompt": "Run the login tests."}}]}})
    out({"type": "assistant", "session_id": session_id, "parent_tool_use_id": call, "message": {"id": f"msg_{uuid.uuid4().hex[:12]}", "content": [{"type": "tool_use", "id": f"toolu_{uuid.uuid4().hex[:12]}", "name": "Bash", "input": {"command": "bun test login"}}]}})
    wait(1.0)
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": call, "content": "2 login tests failed.", "is_error": True}]}})
    answer_with(session_id, "The login tests subagent failed: two tests fail on the new limit.".split(" "))


QUESTIONS = [{"question": "Which store should the limiter use?", "header": "Store", "multiSelect": False, "options": [
    {"label": "In memory", "description": "Simplest; resets on restart and is per process."},
    {"label": "Redis", "description": "Shared across instances; needs the Redis client."},
]}]

MORE_QUESTIONS = QUESTIONS + [
    {"question": "How long is one limit window?", "header": "Window", "multiSelect": False, "options": [
        {"label": "1 minute", "description": "Short bursts recover fast."},
        {"label": "15 minutes", "description": "Smooths load from scripted clients."},
        {"label": "1 hour", "description": "Strict; suits the login route."},
    ]},
    {"question": "Which routes get a limit?", "header": "Routes", "multiSelect": True, "options": [
        {"label": "Login", "description": "POST /login and /reset."},
        {"label": "Search", "description": "GET /search."},
        {"label": "Uploads", "description": "POST /files."},
    ]},
]


WORDY_QUESTIONS = [{"question": "The settings editor puts a \"Counts toward the limit\" switch under every route. Login and reset routes also keep their own toggle, so one route can show two switches that disagree. Which shape should the editor take?", "header": "Limits UX", "multiSelect": False, "options": [
    {"label": "One control per route (Recommended)", "description": "Replace both toggles with one per-route choice: Off / Show only / Enforced. Existing configs keep what they enforce today, and the editor explains the three choices once at the top."},
    {"label": "Set value = enforced", "description": "No switch: a route with a limit value is enforced, a blank one isn't. Existing configs that enforce a route with no value get the default value filled in."},
    {"label": "Keep both", "description": "Leave the editor as it is and add a note."},
]}]


def ask(session_id, questions=QUESTIONS):
    """Starts a question turn; answers it with `answered` once the control response arrives."""
    message = f"msg_{uuid.uuid4().hex[:12]}"
    tool = f"toolu_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": tool, "name": "AskUserQuestion", "input": {"questions": questions}}]}})
    out({"type": "control_request", "request_id": f"ask-{tool}", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": {"questions": questions}, "tool_use_id": tool}})
    return tool


def answered(session_id, tool, response):
    picked = ", ".join((response.get("updatedInput") or {}).get("answers", {}).values()) or "no answer"
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": f"User answered: {picked}", "is_error": False}]}})
    text = f"Going with **{picked}**."
    reply = f"msg_{uuid.uuid4().hex[:12]}"
    out({"type": "assistant", "session_id": session_id, "message": {"id": reply, "content": [{"type": "text", "text": text}]}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": text, "session_id": session_id})


PLAN = """## Rate limit the login route

1. Add `src/middleware/rate-limit.ts`: a sliding window per IP, counted in Redis.
2. Mount it on `POST /login` and `POST /reset`, 10 tries per 15 minutes.
3. Answer `429` with a `Retry-After` header.
4. Tests: the limit, the reset, and the header.
"""


def propose(session_id):
    """Starts a plan-approval turn; `approved` goes on once the control response arrives."""
    message = f"msg_{uuid.uuid4().hex[:12]}"
    tool = f"toolu_{uuid.uuid4().hex[:12]}"
    event({"type": "message_start", "message": {"id": message}})
    wait(0.8)
    out({"type": "assistant", "session_id": session_id, "message": {"id": message, "content": [{"type": "tool_use", "id": tool, "name": "ExitPlanMode", "input": {"plan": PLAN}}]}})
    out({"type": "control_request", "request_id": f"plan-{tool}", "request": {"subtype": "can_use_tool", "tool_name": "ExitPlanMode", "input": {"plan": PLAN}, "tool_use_id": tool}})
    return tool


def approved(session_id, tool, response):
    allowed = response.get("behavior") == "allow"
    text = "User has approved your plan." if allowed else "User declined the plan."
    out({"type": "user", "session_id": session_id, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool, "content": text, "is_error": not allowed}]}})
    if allowed:
        background_turn(session_id, BUILD, BUILD_ANSWER)
    else:
        answer_with(session_id, "I'll keep planning.".split(" "))


MODELS = [
    {"value": "default", "resolvedModel": "claude-opus-demo", "displayName": "Default (recommended)", "description": "Opus 5 \u00b7 Best for everyday, complex tasks", "supportsEffort": True, "supportedEffortLevels": ["low", "medium", "high", "xhigh"]},
    {"value": "opus", "resolvedModel": "claude-opus-demo", "displayName": "Opus 5", "supportsEffort": True, "supportedEffortLevels": ["low", "medium", "high", "xhigh"]},
    {"value": "sonnet", "resolvedModel": "claude-sonnet-demo", "displayName": "Sonnet 5", "supportsEffort": True, "supportedEffortLevels": ["low", "medium", "high"]},
    {"value": "haiku", "resolvedModel": "claude-haiku-demo", "displayName": "Haiku 4", "supportsEffort": False},
]

COMMANDS = [
    {"name": "clear", "description": "Clear conversation history and free up context", "builtin": True},
    {"name": "compact", "description": "Clear the conversation but keep a summary in context", "argumentHint": "<optional instructions>", "builtin": True},
    {"name": "context", "description": "Show how the context window is used", "builtin": True},
    {"name": "review", "description": "Review the open pull request (user)", "descriptionEnding": " (user)", "argumentHint": "[PR_NUMBER]"},
    {"name": "release-notes", "description": "Draft release notes from the commits since the last tag (project)", "descriptionEnding": " (project)"},
    {"name": "retry-banner", "description": "Check the rate-limit banner against the API's Retry-After (project)", "descriptionEnding": " (project)"},
]


def cleared(session_id):
    """`/clear` as claude 2.1.341 streams it: a reset to a new conversation id, a fresh init, and an empty result."""
    new_id = str(uuid.uuid4())
    out({"type": "conversation_reset", "new_conversation_id": new_id, "uuid": new_id, "trigger": "clear", "session_id": session_id})
    out({"type": "system", "subtype": "init", "session_id": new_id, "permissionMode": "default", "model": "claude-opus-demo"})
    out({"type": "result", "subtype": "success", "is_error": False, "result": "", "session_id": new_id})
    return new_id


def local_command(session_id, text):
    """A built-in that prints: its output comes back as a replayed `<local-command-stdout>` record."""
    out({"type": "user", "session_id": session_id, "uuid": str(uuid.uuid4()), "isReplay": True, "message": {"role": "user", "content": f"<local-command-stdout>{text}</local-command-stdout>"}})
    out({"type": "result", "subtype": "success", "is_error": False, "result": "", "session_id": session_id})


def answer_request(record):
    request = record.get("request", {})
    response = {"models": MODELS, "commands": COMMANDS} if request.get("subtype") == "initialize" else {}
    out({"type": "control_response", "response": {"subtype": "success", "request_id": record.get("request_id"), "response": response}})


def keep_transcript(session_id):
    """The daemon resumes claude in the terminal only when claude's transcript of the conversation exists, so leave one
    where claude would (`transcript_file` in the daemon's claude.rs)."""
    config = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.expanduser("~/.claude")
    folder = "".join(c if c.isascii() and (c.isalnum() or c == "-") else "-" for c in os.path.realpath(os.getcwd()))
    path = os.path.join(config, "projects", folder, f"{session_id}.jsonl")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if not os.path.exists(path):
        with open(path, "w") as f:
            f.write(json.dumps({"type": "summary", "summary": "Rate limit the login route", "leafUuid": str(uuid.uuid4())}) + "\n")


def main():
    args = sys.argv[1:]
    session_id = next((args[i + 1] for i, a in enumerate(args[:-1]) if a in ("--session-id", "--resume")), str(uuid.uuid4()))
    mode = next((args[i + 1] for i, a in enumerate(args[:-1]) if a == "--permission-mode"), "default")
    model = next((args[i + 1] for i, a in enumerate(args[:-1]) if a == "--model"), "default")
    out({"type": "system", "subtype": "init", "session_id": session_id, "permissionMode": mode, "model": next((m["resolvedModel"] for m in MODELS if model in (m["value"], m["resolvedModel"])), model)})
    keep_transcript(session_id)
    asking = None
    planning = None
    for line in sys.stdin:
        try:
            record = json.loads(line)
        except ValueError:
            continue
        if record.get("type") == "user":
            content = record.get("message", {}).get("content", "")
            if not isinstance(content, str):
                content = " ".join(b.get("text", "") for b in content if isinstance(b, dict))
            if content.strip() == "/clear":
                session_id = cleared(session_id)
            elif content.strip() == "/context":
                local_command(session_id, "Context: 38.2k of 200k tokens (19%)")
            elif content.strip().startswith("/compact"):
                out({"type": "system", "subtype": "compact_boundary", "session_id": session_id, "uuid": str(uuid.uuid4()), "compact_metadata": {"trigger": "manual", "pre_tokens": 38200, "post_tokens": 6100}})
                out({"type": "user", "session_id": session_id, "uuid": str(uuid.uuid4()), "isReplay": True, "message": {"role": "user", "content": "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\nSummary: the login route got a rate limit."}})
                local_command(session_id, "Compacted")
            elif content.lstrip().startswith("/release-notes"):
                answer_with(session_id, NOTES)
            elif "propose" in content.lower():
                planning = propose(session_id)
            elif "wordy" in content.lower():
                asking = ask(session_id, WORDY_QUESTIONS)
            elif "serve" in content.lower():
                shells_turn(session_id)
            elif "background" in content.lower():
                background_turn(session_id)
            elif content.strip().lower() == "finish":
                finish_background(session_id)
            elif content.strip().lower() == "fail":
                fail_turn(session_id)
            elif "summary" in content.lower():
                answer_with(session_id, SUMMARY)
            elif "skill" in content.lower():
                skill_turn(session_id)
            elif "long" in content.lower():
                long_turn(session_id)
            elif "plan" in content.lower():
                plan_turn(session_id)
            elif "questions" in content.lower():
                asking = ask(session_id, MORE_QUESTIONS)
            elif "ask" in content.lower():
                asking = ask(session_id)
            else:
                turn(session_id)
        elif record.get("type") == "control_response" and planning:
            approved(session_id, planning, record.get("response", {}).get("response", {}))
            planning = None
        elif record.get("type") == "control_response" and asking:
            answered(session_id, asking, record.get("response", {}).get("response", {}))
            asking = None
        elif record.get("type") == "control_request":
            answer_request(record)
            if record.get("request", {}).get("subtype") == "stop_task":
                stop_shell(session_id, record["request"].get("task_id"))
            # claude 2.1 names the mode it moved to, as the daemon expects.
            if record.get("request", {}).get("subtype") == "set_permission_mode":
                out({"type": "system", "subtype": "status", "status": None, "permissionMode": record["request"].get("mode"), "session_id": session_id})


if __name__ == "__main__":
    main()
