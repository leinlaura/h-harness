"""`h gui` — the same agent behind a tiny localhost page. stdlib http.server,
one shared HTML file, chat streamed back as NDJSON. No new deps."""
import json
import os
import sys
import threading
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from . import agent, store

INDEX = next(
    p for p in (
        Path(__file__).resolve().parents[2] / "web" / "index.html",
        Path(__file__).with_name("index.html"),
    )
    if p.exists()
)

LOCK = threading.Lock()


class _Web:
    """UI-shaped adapter: agent events become NDJSON lines to the browser."""

    def __init__(self, emit):
        self.emit = emit

    def reply(self, events):
        text, usage = "", None
        for ev in events:
            if ev[0] == "tok":
                self.emit({"k": "tok", "t": ev[1]})
            else:
                _, text, usage, _ = ev
        return text, usage

    def tool(self, cmd, out):
        self.emit({"k": "tool", "cmd": cmd, "out": out})

    def info(self, msg):
        self.emit({"k": "info", "t": msg})


def _handler(cli, st):
    class H(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def _body(self):
            n = int(self.headers.get("Content-Length", 0))
            return json.loads(self.rfile.read(n) or b"{}")

        def _send(self, data, ctype="text/plain"):
            b = data if isinstance(data, bytes) else data.encode()
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)

        def _json(self, v):
            self._send(json.dumps(v), "application/json")

        def _emit(self, v):
            self.wfile.write(json.dumps(v).encode() + b"\n")
            self.wfile.flush()

        def _distill_bg(self):
            """Fold the outgoing session into MEMORY.md on a thread."""
            if st["sess"].events():
                threading.Thread(target=agent.distill,
                                 args=(cli, st["model"], st["sess"]), daemon=True).start()

        def do_GET(self):
            p = self.path
            if p == "/":
                self._send(INDEX.read_bytes(), "text/html")
            elif p == "/api/state":
                self._json({"model": st["model"], "ctx": st["ctx"], "session": st["sess"].path.stem})
            elif p == "/api/models":
                self._json([{"id": i, "status": s} for i, s in agent.catalog(cli).items()])
            elif p == "/api/sessions":
                self._json([{"id": s.path.stem, "prompt": s.first_prompt()}
                            for s in store.Session.all()[-50:][::-1]])
            elif p == "/api/memory":
                self._send(store.MEMORY.read_text() if store.MEMORY.exists() else "(no memory yet)")
            else:
                self._send("not found")

        def do_POST(self):
            b, p = self._body(), self.path
            if p == "/api/chat":
                self._chat(b.get("text", ""))
            elif p == "/api/interrupt":
                agent.INTERRUPTED.set()
                self._json({"ok": True})
            elif p == "/api/model":
                self._model(b.get("id", "").lower())
            elif p == "/api/new":
                with LOCK:
                    self._distill_bg()
                    st["sess"] = store.Session.create()
                    st["messages"][:] = st["messages"][:1]
                    st["ctx"] = 0
                self._json({"session": st["sess"].path.stem})
            elif p == "/api/load":
                self._load(b.get("id", ""))
            else:
                self._send("not found")

        def _model(self, arg):
            cat = agent.catalog(cli)
            match = next((m for m in cat if arg in m.lower()), None)
            with LOCK:
                if not match:
                    return self._json({"err": f"no model matching '{arg}'"})
                st["model"] = match
                if cat[match] != "loaded":
                    try:
                        agent.warm(cli, match)
                    except Exception:
                        pass
                self._json({"model": match})

        def _load(self, sid):
            sess = store.Session(store.SESSIONS / f"{sid}.jsonl")
            if not sid or not sess.path.exists():
                return self._json({"err": "no such session"})
            events, messages = sess.events(), sess.messages()
            with LOCK:
                self._distill_bg()
                st["sess"], st["ctx"] = sess, 0
                st["messages"][:] = st["messages"][:1] + messages
            self._json({"session": sid, "events": events})

        def _chat(self, text):
            text = text.strip()
            if not text:
                return self._json({"err": "empty"})
            agent.INTERRUPTED.clear()
            self.send_response(200)
            self.send_header("Content-Type", "application/x-ndjson")
            self.end_headers()
            self.close_connection = True
            with LOCK:
                st["sess"].log(k="user", text=text)
                st["messages"].append({"role": "user", "content": text})
                usage = agent.run(cli, st["model"], st["messages"], st["sess"], _Web(self._emit))
                if usage:
                    st["ctx"] = usage.prompt_tokens
                self._emit({"k": "done", "ctx": st["ctx"], "session": st["sess"].path.stem})

    return H


def serve(cli, mdl):
    st = {
        "sess": store.Session.create(),
        "messages": [{"role": "system", "content":
                      agent.SYSTEM.format(cwd=os.getcwd(), mem=store.MEMORY)}],
        "model": mdl,
        "ctx": 0,
    }
    port = int(os.environ.get("H_GUI_PORT", "7337"))
    try:
        srv = ThreadingHTTPServer(("127.0.0.1", port), _handler(cli, st))
    except OSError as e:
        sys.exit(f"h gui: cannot bind port {port}: {e}")
    url = f"http://localhost:{port}"
    print(f"h gui → {url}", file=sys.stderr)
    webbrowser.open(url)
    srv.serve_forever()
