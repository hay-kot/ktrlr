#!/usr/bin/env python3
"""A made-up `codex app-server` for the demo home: enough of codex's JSON-RPC on stdio for the conversation view to start, list
its models and skills, and answer each message with one short made-up turn. Unknown requests get an empty result."""

import json
import sys
import uuid

THREAD = "th-" + uuid.uuid4().hex[:12]

MODELS = [
    {"id": "gpt-demo", "model": "gpt-demo", "displayName": "GPT Demo", "isDefault": True,
     "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "medium"}, {"reasoningEffort": "high"}]},
]

SKILLS = [
    {"name": "release-notes", "shortDescription": "Draft release notes from the commits since the last tag", "path": "/demo/skills/release-notes/SKILL.md", "enabled": True},
    {"name": "deploy-check", "shortDescription": "Check that staging matches main before a deploy", "path": "/demo/skills/deploy-check/SKILL.md", "enabled": True},
    {"name": "triage", "shortDescription": "Sort new issues by area and label them", "path": "/demo/skills/triage/SKILL.md", "enabled": True},
]


def out(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def turn(text):
    turn_id = "turn-" + uuid.uuid4().hex[:8]
    out({"method": "turn/started", "params": {"threadId": THREAD, "turn": {"id": turn_id, "status": "inProgress", "items": []}}})
    item = {"type": "agentMessage", "id": "msg-" + uuid.uuid4().hex[:8], "text": f"Done: {text.strip()[:60]}"}
    out({"method": "item/completed", "params": {"threadId": THREAD, "turnId": turn_id, "item": item}})
    out({"method": "turn/completed", "params": {"threadId": THREAD, "turn": {"id": turn_id, "status": "completed", "items": []}}})


def result(method, params):
    if method == "initialize":
        return {"userAgent": "codex-demo/1.0.0"}
    if method in ("thread/start", "thread/resume"):
        return {"thread": {"id": THREAD, "turns": []}, "model": "gpt-demo", "reasoningEffort": "medium"}
    if method == "model/list":
        return {"data": MODELS}
    if method == "skills/list":
        return {"data": [{"cwd": params.get("cwd", ""), "skills": SKILLS, "errors": []}]}
    if method == "turn/start":
        return {"turn": {"id": "turn-pending", "status": "inProgress", "items": []}}
    return {}


for line in sys.stdin:
    try:
        record = json.loads(line)
    except ValueError:
        continue
    method, rid = record.get("method"), record.get("id")
    if method is None or rid is None:
        continue
    # A real codex reads an id as an i64, and answers nothing to a larger one, not even an error.
    if isinstance(rid, int) and rid > 2**63 - 1:
        continue
    params = record.get("params") or {}
    out({"id": rid, "result": result(method, params)})
    if method == "turn/start":
        texts = [i.get("text", "") for i in params.get("input", []) if i.get("type") == "text"]
        turn(" ".join(texts))
