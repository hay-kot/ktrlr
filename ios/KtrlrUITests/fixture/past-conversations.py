"""Writes made-up past claude conversations of a repository into a demo home and prints the id of the newest:
past-conversations.py <demo home> <repository folder>"""
import json, os, re, sys, time, uuid

home, folder = sys.argv[1], os.path.realpath(sys.argv[2])
records = os.path.join(home, ".claude/projects", re.sub("[^A-Za-z0-9]", "-", folder))
os.makedirs(records, exist_ok=True)
titles = ["Find why pantry search misses plurals", "Add a unit picker to the ingredient editor", "Speed up the recipe import"]
idents = [str(uuid.uuid5(uuid.NAMESPACE_URL, title)) for title in titles]
for days, (ident, title) in enumerate(zip(idents, titles), start=1):
    at = time.time() - days * 86400
    stamp = time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(at))
    path = os.path.join(records, ident + ".jsonl")
    with open(path, "w") as out:
        for role, content in (("user", title), ("assistant", [{"type": "text", "text": "Done."}])):
            record = {"type": role, "uuid": str(uuid.uuid4()), "sessionId": ident, "cwd": folder, "gitBranch": "main", "timestamp": stamp, "message": {"role": role, "content": content}}
            out.write(json.dumps(record) + "\n")
    os.utime(path, (at, at))
print(idents[0])
