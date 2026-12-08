#!/usr/bin/env python3
"""Writes a made-up claude transcript (JSONL, the shape of ~/.claude/projects/*/<id>.jsonl)
for conversation-view screenshots: a person's ask, thinking, tool calls with results and a
Markdown answer with code. Nothing in it is real.

    make-transcript.py <out.jsonl> [turns]

turns repeats the conversation that many times (default 1), for a long
transcript to time the view with.
"""
import json
import sys
import uuid

lines = []
n = 0


def uid():
    global n
    n += 1
    return str(uuid.UUID(int=n))


def user(text):
    lines.append({"type": "user", "uuid": uid(), "message": {"role": "user", "content": text}})


# Message and tool ids carry the repeat, so each repeat folds into its own items.
repeat = 0


def assistant(msg_id, block):
    lines.append({"type": "assistant", "uuid": uid(), "message": {"id": f"{msg_id}_{repeat}", "role": "assistant", "content": [block]}})


def tool(msg_id, tool_id, name, tool_input, output, is_error=False):
    tool_id = f"{tool_id}_{repeat}"
    assistant(msg_id, {"type": "tool_use", "id": tool_id, "name": name, "input": tool_input})
    lines.append({"type": "user", "uuid": uid(), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_id, "content": output, "is_error": is_error}]}})


def conversation():
    user("The login endpoint has no rate limit. Add one: 5 attempts per minute per IP, and a clear 429 when it trips.")
    assistant("msg_1", {"type": "thinking", "thinking": "I need to find the login route, see whether there is any middleware layer already, and check how tests hit the endpoint."})
    assistant("msg_1", {"type": "text", "text": "I'll start with the login route and the middleware it already uses."})
    tool("msg_1", "toolu_1", "Read", {"file_path": "src/routes/login.ts"}, "import { Router } from \"express\";\nimport { verify } from \"../auth\";\n\nexport const login = Router();\n\nlogin.post(\"/login\", async (req, res) => {\n  const user = await verify(req.body.email, req.body.password);\n  if (!user) return res.status(401).json({ error: \"invalid credentials\" });\n  res.json({ token: user.token });\n});\n")
    tool("msg_1", "toolu_2", "Grep", {"pattern": "rateLimit|limiter", "path": "src"}, "No matches found")
    assistant("msg_2", {"type": "text", "text": "There is no limiter yet. I'll add a small in-memory one keyed by IP, so the route needs no new dependency."})
    tool("msg_2", "toolu_3", "Write", {"file_path": "src/middleware/rate-limit.ts", "content": "export function rateLimit(max: number, windowMs: number) { /* ... */ }\n"}, "File created successfully at: src/middleware/rate-limit.ts")
    tool("msg_2", "toolu_4", "Edit", {"file_path": "src/routes/login.ts", "old_string": "login.post(\"/login\", async", "new_string": "login.post(\"/login\", rateLimit(5, 60_000), async"}, "The file src/routes/login.ts has been updated.")
    tool("msg_2", "toolu_5", "Bash", {"command": "bun test test/login.test.ts", "description": "Run the login tests"}, "bun test v1.2.0\n\ntest/login.test.ts:\n✓ logs in with a valid password [12.00ms]\n✓ rejects a wrong password [3.00ms]\n✓ answers 429 after five attempts [8.00ms]\n\n 3 pass\n 0 fail\nRan 3 tests across 1 file. [41.00ms]")
    tool("msg_2", "toolu_6", "Task", {"description": "Check the other auth routes", "subagent_type": "Explore", "prompt": "List the routes that take a password and say which have a limit."}, "Only /login takes a password. /signup is behind the captcha check.")
    tool("msg_2", "toolu_7", "Task", {"description": "Review the limiter", "subagent_type": "code-reviewer", "prompt": "Review src/middleware/rate-limit.ts for races and leaks."}, "No race: Node runs the handler on one thread. The map never shrinks; clear entries past their reset.")
    assistant("msg_3", {"type": "text", "text": """Done. `POST /login` now allows **5 attempts per minute per IP** and answers `429` after that.

## What changed

- `src/middleware/rate-limit.ts`: a fixed-window limiter keyed by `req.ip`.
- `src/routes/login.ts`: the route runs `rateLimit(5, 60_000)` before it checks the password.
- `test/login.test.ts`: a test for the sixth attempt.

```ts
export function rateLimit(max: number, windowMs: number) {
  const hits = new Map<string, { count: number; reset: number }>();
  return (req: Request, res: Response, next: NextFunction) => {
    const now = Date.now();
    const hit = hits.get(req.ip) ?? { count: 0, reset: now + windowMs };
    if (now > hit.reset) Object.assign(hit, { count: 0, reset: now + windowMs });
    if (++hit.count > max) {
      res.setHeader("Retry-After", Math.ceil((hit.reset - now) / 1000));
      return res.status(429).json({ error: "too many attempts" });
    }
    hits.set(req.ip, hit);
    next();
  };
}
```

The map lives in one process. If the API runs on more than one instance, move the counts to Redis so the limit holds across them."""})
    user("""Nice. Two follow-ups:

- Does the 429 tell the client when to try again?
- Keep `windowMs` in config, not hard-coded.

Something like:

```ts
export const limits = { login: { max: 5, windowMs: 60_000 } };
```""")
    assistant("msg_4", {"type": "text", "text": "Yes: it sets `Retry-After` to the seconds left in the window, so a client can wait exactly that long."})

for repeat in range(int(sys.argv[2]) if len(sys.argv) > 2 else 1):
    conversation()

with open(sys.argv[1], "w") as out:
    for line in lines:
        out.write(json.dumps(line) + "\n")
