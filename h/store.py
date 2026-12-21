"""Persistence: append-only JSONL sessions + MEMORY.md under ~/.h."""
import json
import os
import time
from pathlib import Path

def _home():
    """Store location: $H_HOME, else the nearest ancestor containing .h/,
    else ~/.h. `mkdir .h` in a repo gives it its own sessions and memory."""
    if env := os.environ.get("H_HOME"):
        return Path(env)
    for d in (Path.cwd(), *Path.cwd().parents):
        if (d / ".h").is_dir():
            return d / ".h"
    return Path.home() / ".h"


HOME = _home()
SESSIONS = HOME / "sessions"
MEMORY = HOME / "MEMORY.md"
HISTORY = HOME / "history"


class Session:
    """One conversation. The .jsonl event log is the source of truth;
    the sibling .md is the human-readable transcript."""

    def __init__(self, path):
        self.path = Path(path)

    @classmethod
    def create(cls):
        SESSIONS.mkdir(parents=True, exist_ok=True)
        return cls(SESSIONS / f"{time.strftime('%Y-%m-%d-%H%M%S')}.jsonl")

    @classmethod
    def last(cls):
        files = sorted(SESSIONS.glob("*.jsonl"))
        return cls(files[-1]) if files else None

    @classmethod
    def all(cls):
        return [cls(p) for p in sorted(SESSIONS.glob("*.jsonl"))]

    def log(self, **event):
        with self.path.open("a") as f:
            f.write(json.dumps({"ts": round(time.time(), 3), **event}) + "\n")

    def events(self):
        if not self.path.exists():
            return []
        return [json.loads(line) for line in self.path.read_text().splitlines() if line.strip()]

    def first_prompt(self):
        return next((e["text"] for e in self.events() if e["k"] == "user"), "")

    def messages(self):
        """Rebuild an OpenAI-style message list for resume."""
        msgs = []
        for e in self.events():
            if e["k"] == "user":
                msgs.append({"role": "user", "content": e["text"]})
            elif e["k"] == "asst":
                msgs.append({"role": "assistant", "content": e["text"]})
            elif e["k"] == "out":
                msgs.append({"role": "user", "content": f"`{e['cmd']}` output:\n```\n{e['out']}\n```"})
        return msgs

    def render_md(self):
        """The readable transcript — also written as <id>.md at session end."""
        parts = [f"# {self.path.stem}\n"]
        for e in self.events():
            if e["k"] == "user":
                parts.append(f"\n**you** — {e['text']}\n")
            elif e["k"] == "asst":
                parts.append(f"\n**h** — {e['text']}\n")
            elif e["k"] == "out":
                parts.append(f"\n```console\n$ {e['cmd']}\n{e['out']}\n```\n")
        return "".join(parts)

    def write_md(self):
        md = self.path.with_suffix(".md")
        md.write_text(self.render_md())
        return md


def remember(text):
    HOME.mkdir(parents=True, exist_ok=True)
    with MEMORY.open("a") as f:
        f.write(f"- {text}\n")
