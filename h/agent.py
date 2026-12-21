"""The agent: one bash tool expressed as fenced blocks the model emits."""
import os
import re
import subprocess
import sys
import time
from openai import OpenAI

from . import store

BLOCK = re.compile(r"```(?:bash|sh)\s*\n(.*?)```", re.S)
MAX_OUT = 6000
TIMEOUT = 120

SYSTEM = """\
You are h, an agent in a terminal at {cwd}. To act, emit bash in a fenced block:

```sh
command
```

Its output returns to you as a user message. Anything outside a block is shown to the user. One step at a time: run, read the output, decide next.

Rules:
- Stay in {cwd} unless asked. Quote paths with spaces. Non-interactive commands only — no editors, pagers, sudo, or anything that waits for input. Chain independent commands with &&.
- On your first step, read {mem} and ./H.md if they exist — they hold what you have learned about this user and project.
- When you learn a durable preference (style, tooling, conventions), append one line to {mem} via bash. Keep it under 60 lines.
- Prefer acting over narrating. When the task is done, give a short summary with no code blocks."""

DISTILL = """\
Below is your memory file and a finished session. Rewrite the memory file: fold in any new durable preferences or project facts worth keeping, drop anything stale. Output ONLY the new memory file, as markdown bullets, under 60 lines."""


def client():
    return OpenAI(
        base_url=os.environ.get("H_BASE", "http://localhost:9931/v1"),
        api_key=os.environ.get("H_KEY", "local"),
    )


def model(cli):
    if m := os.environ.get("H_MODEL"):
        return m
    try:
        return cli.models.list().data[0].id
    except Exception:
        sys.exit(f"h: can't reach {cli.base_url} — is `llama serve` running?")


def stream(cli, mdl, messages):
    """Yield ('tok', text) chunks, then ('done', full_text, usage, seconds)."""
    t0 = time.time()
    text, usage = "", None
    for chunk in cli.chat.completions.create(
        model=mdl, messages=messages, stream=True,
        stream_options={"include_usage": True},
    ):
        if chunk.choices and chunk.choices[0].delta.content:
            text += chunk.choices[0].delta.content
            yield ("tok", chunk.choices[0].delta.content)
        if chunk.usage:
            usage = chunk.usage
    yield ("done", text, usage, time.time() - t0)


def bash(cmd):
    try:
        p = subprocess.run(cmd, shell=True, capture_output=True, text=True, timeout=TIMEOUT)
        out = (p.stdout + p.stderr).strip()
        if p.returncode:
            out += f"\n[exit {p.returncode}]"
    except subprocess.TimeoutExpired:
        out = f"[timed out after {TIMEOUT}s]"
    out = out[:MAX_OUT] + ("\n…[truncated]" if len(out) > MAX_OUT else "")
    return out or "(no output)"


def run(cli, mdl, messages, sess, ui):
    """Reply → execute any sh blocks → feed output back. Ends when the
    model answers with no blocks."""
    while True:
        text, usage = ui.reply(stream(cli, mdl, messages))
        sess.log(k="asst", text=text)
        messages.append({"role": "assistant", "content": text})
        blocks = [b.strip() for b in BLOCK.findall(text)]
        if not blocks:
            return usage
        for cmd in blocks:
            out = bash(cmd)
            ui.tool(cmd, out)
            sess.log(k="out", cmd=cmd, out=out)
            messages.append({"role": "user", "content": f"`{cmd}` output:\n```\n{out}\n```"})


def distill(cli, mdl, sess):
    """Post-session: fold what was learned into MEMORY.md."""
    old = store.MEMORY.read_text() if store.MEMORY.exists() else "(empty)"
    prompt = DISTILL + f"\n\n<memory>\n{old}\n</memory>\n\n<session>\n{sess.render_md()[-8000:]}\n</session>"
    resp = cli.chat.completions.create(model=mdl, messages=[{"role": "user", "content": prompt}])
    store.MEMORY.parent.mkdir(parents=True, exist_ok=True)
    store.MEMORY.write_text(resp.choices[0].message.content.strip() + "\n")
