"""Gives a fresh Silas a profile and two bots on the scripted model, through its phone server."""
import json, sys, time, urllib.request
TOKEN = "seed"
def call(cmd, **args):
    r = urllib.request.Request(f"http://127.0.0.1:8740/api/invoke/{cmd}", json.dumps(args).encode(), {"Content-Type": "application/json", "Authorization": f"Bearer {TOKEN}"})
    try: return json.load(urllib.request.urlopen(r, timeout=20))
    except urllib.error.HTTPError as e: sys.exit(f"{cmd}: {e.read()}")
for _ in range(60):
    try: urllib.request.urlopen("http://127.0.0.1:8740/", timeout=2); break
    except OSError: time.sleep(1)
call("profile_create", name="Alex")
have = [b["name"] for b in call("workspace_load")["bots"]]
for name, title in [("Nova", "Everyday helper"), ("Quill", "Writer")]:
    if name in have: continue
    call("bot_create", draft={"name": name, "title": title, "instructions": "Be brief."})
for bot in call("workspace_load")["bots"]:
    call("bot_update", patch={"botId": bot["id"], "connection": {"provider": "ollama", "model": "maccheck:latest", "baseUrl": "http://127.0.0.1:11434", "workspaceActions": True}})
print(json.dumps([{k: b.get(k) for k in ("id", "name", "connection")} for b in call("workspace_load")["bots"]]))
