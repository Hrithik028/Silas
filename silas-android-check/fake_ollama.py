"""Answers like a local Ollama so Silas can chat without an account. Tool calls are scripted by words in the message."""
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
LOG = open(sys.argv[1], "a", buffering=1)
PLAN = [("remember", "memory_save", {"title": "Mac check code", "body": "The Mac check code is MAPLE-42."}),
        ("webpage", "browser_open", {"url": "http://127.0.0.1:8123/"}),
        ("resume", "create_document", {"path": "Mac check/Sample resume", "content": "# Alex Smith\nalex@example.com\n\n## Experience\n### Analyst | 2020 - 2024\n- Built reports"}),
        ("newchat", "create_chat", {"title": "Trip plans", "bot": "Quill"}),
        ("folder", "files_list", {})]
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def send(self, body, kind="application/json", code=200):
        self.send_response(code); self.send_header("Content-Type", kind); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def do_GET(self):
        LOG.write(f"GET {self.path}\n")
        if self.path == "/api/tags": return self.send(json.dumps({"models": [{"name": "maccheck:latest", "model": "maccheck:latest"}]}).encode())
        if self.path.startswith("/v1/models"):
            ok = self.headers.get("Authorization") == "Bearer mac-check-key"
            return self.send(json.dumps({"data": [{"id": "maccheck", "object": "model"}]}).encode(), code=200 if ok else 401)
        self.send(b"{}", code=404)
    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        msgs = req["messages"]; last = msgs[-1]; tools = [t["function"]["name"] for t in req.get("tools", [])]
        said = str(last.get("content")); LOG.write(f"POST {self.path} last={last['role']}: {said[:600]!r} tools={tools}\n")
        self.send_response(200); self.send_header("Content-Type", "application/x-ndjson"); self.end_headers()
        def out(message, done=False): self.wfile.write((json.dumps({"model": "maccheck", "message": message, "done": done}) + "\n").encode()); self.wfile.flush()
        if last["role"] == "user":
            for word, name, args in PLAN:
                if word in said.lower() and name in tools:
                    out({"role": "assistant", "content": "", "tool_calls": [{"function": {"name": name, "arguments": args}}]}); out({"role": "assistant", "content": ""}, True); return
        slow = 0.6 if "slowly" in said.lower() else 0.05
        words = (f"Tool said: {said[:160]}" if last["role"] == "tool" else f"Fake model heard {len(msgs)} messages. " + ("counting " * 40 if slow > 0.1 else "Reply from the Mac check model.")).split(" ")
        try:
            for w in words: out({"role": "assistant", "content": w + " "}); time.sleep(slow)
            out({"role": "assistant", "content": ""}, True)
        except BrokenPipeError: LOG.write("client stopped the reply\n")
class Page(H):
    def do_GET(self): self.send(b"<!doctype html><title>Mac check page</title><body style='font:24px sans-serif'><h1>Hello from the Mac check page</h1><a href='/two'>Second page</a><input aria-label='Name'></body>", "text/html")
import threading
from socketserver import TCPServer
# HTTPServer looks up the host name while binding, which is slow on macOS and asks for the local network.
ThreadingHTTPServer.server_bind = lambda self: (TCPServer.server_bind(self), setattr(self, "server_name", "localhost"), setattr(self, "server_port", self.server_address[1]))
threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", 8123), Page).serve_forever, daemon=True).start()
ThreadingHTTPServer(("127.0.0.1", 11434), H).serve_forever()
