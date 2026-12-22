"""The agent: one bash tool expressed as fenced blocks the model emits."""
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path
from openai import OpenAI

from . import store

BLOCK = re.compile(r"```(?:bash|sh)\s*\n(.*?)```", re.S)
MAX_OUT = 6000
TIMEOUT = 120

# Checked between steps and while a command runs; the CLI sets it on
# Ctrl-C, the GUI's /api/interrupt sets it — work unwinds gracefully.
INTERRUPTED = threading.Event()

# True when h spawned the llama service itself — then it owns the
# lifecycle and stops it on exit. A pre-running service is left alone.
STARTED = False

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
Below is your memory file and a finished session. Output ONLY new durable preferences or project facts worth adding — markdown bullets, one per line, at most 8. If the session taught nothing worth keeping, output the single word NONE."""


def client():
    return OpenAI(
        base_url=os.environ.get("H_BASE", "http://localhost:9931/v1"),
        api_key=os.environ.get("H_KEY", "local"),
    )


def _root(cli):
    """Router base without the /v1 suffix — for /health and /models."""
    return str(cli.base_url).rstrip("/").removesuffix("/v1")


def catalog(cli):
    """Every model the router can serve: id -> status (loaded, unloaded, …)."""
    try:
        with urllib.request.urlopen(_root(cli) + "/models", timeout=5) as r:
            return {m["id"]: m["status"]["value"] for m in json.load(r)["data"]}
    except Exception:
        return {}


def llama_bin():
    p = os.environ.get("H_LLAMA") or shutil.which("llama")
    if p:
        return p
    p = Path.home() / "llama.cpp/build/bin/llama"
    return str(p) if p.is_file() else None


def ensure_server(info):
    """Bring up the llama service (llama serve's router) if unreachable."""
    try:
        urllib.request.urlopen(_root(client()) + "/health", timeout=2)
        return
    except Exception:
        pass
    b = llama_bin()
    if not b:
        sys.exit("h: llama service down and no `llama` binary found — set H_LLAMA=/path/to/llama")
    global STARTED
    info("starting llama service…")
    subprocess.Popen([b, "service", "start"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    STARTED = True
    for _ in range(50):
        try:
            urllib.request.urlopen(_root(client()) + "/health", timeout=2)
            return
        except Exception:
            time.sleep(0.2)
    sys.exit("h: llama service failed to start")


def stop_service():
    """Stop the llama service if h started it (no-op otherwise)."""
    global STARTED
    if not STARTED:
        return
    STARTED = False
    if b := llama_bin():
        subprocess.run([b, "service", "stop"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def model(cli):
    if m := os.environ.get("H_MODEL"):
        return m
    cat = catalog(cli)
    for mid, status in cat.items():
        if status == "loaded":
            return mid
    if cat:
        return next(iter(cat))  # unloaded: router autoloads on first request
    sys.exit("h: no models cached — `llama download -hf <model>` first")


def warm(cli, mdl):
    """Trigger the router's autoload with a throwaway request."""
    cli.chat.completions.create(
        model=mdl, messages=[{"role": "user", "content": "hi"}], max_tokens=1)


def stream(cli, mdl, messages):
    """Yield ('tok', text) chunks, then ('done', full_text, usage, seconds)."""
    t0 = time.time()
    text, usage = "", None
    for chunk in cli.chat.completions.create(
        model=mdl, messages=messages, stream=True,
        stream_options={"include_usage": True},
    ):
        if INTERRUPTED.is_set():
            break
        if chunk.choices and chunk.choices[0].delta.content:
            text += chunk.choices[0].delta.content
            yield ("tok", chunk.choices[0].delta.content)
        if chunk.usage:
            usage = chunk.usage
    yield ("done", text, usage, time.time() - t0)


def bash(cmd):
    # Own process group (start_new_session) so kill reaches children too
    # — pipelines, sleeps — mirroring the Rust implementation.
    p = subprocess.Popen(cmd, shell=True, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, text=True, start_new_session=True)
    deadline = time.time() + TIMEOUT
    kill = lambda: os.killpg(os.getpgid(p.pid), signal.SIGTERM)  # noqa: E731
    while True:
        try:
            out = (p.communicate(timeout=0.05)[0] or "").strip()
            if p.returncode:
                out += f"\n[exit {p.returncode}]"
            break
        except subprocess.TimeoutExpired:
            msg = None
            if INTERRUPTED.is_set():
                msg = "[interrupted]"
            elif time.time() >= deadline:
                msg = f"[timed out after {TIMEOUT}s]"
            if msg:
                try:
                    kill()
                except Exception:
                    p.kill()
                p.wait()
                return msg
        except KeyboardInterrupt:
            INTERRUPTED.set()
            try:
                kill()
            except Exception:
                p.kill()
            p.wait()
            return "[interrupted]"
    out = out[:MAX_OUT] + ("\n…[truncated]" if len(out) > MAX_OUT else "")
    return out or "(no output)"


NUDGE_AT, MAX_STEPS = 15, 25


def run(cli, mdl, messages, sess, ui):
    """Reply → execute any sh blocks → feed output back. Ends when the
    model answers with no blocks, or MAX_STEPS is hit."""
    steps = 0
    while True:
        text, usage = ui.reply(stream(cli, mdl, messages))
        sess.log(k="asst", text=text)
        messages.append({"role": "assistant", "content": text})
        # Interrupted mid-reply: keep the partial text but don't run any
        # half-streamed command the model may have emitted.
        if INTERRUPTED.is_set():
            return usage
        blocks = [b.strip() for b in BLOCK.findall(text)]
        if not blocks:
            return usage
        steps += len(blocks)
        if steps >= MAX_STEPS:
            ui.info(f"step limit ({MAX_STEPS}) reached — stopping")
            return usage
        if steps >= NUDGE_AT:
            messages.append({"role": "user", "content":
                "You have run many commands. Reply with your final answer now — no more code blocks."})
        for cmd in blocks:
            out = bash(cmd)
            ui.tool(cmd, out)
            sess.log(k="out", cmd=cmd, out=out)
            messages.append({"role": "user", "content": f"`{cmd}` output:\n```\n{out}\n```"})
            if INTERRUPTED.is_set():
                return usage


def distill(cli, mdl, sess):
    """Post-session: append new learnings to MEMORY.md (fast, bounded)."""
    old = store.MEMORY.read_text() if store.MEMORY.exists() else "(empty)"
    prompt = DISTILL + f"\n\n<memory>\n{old}\n</memory>\n\n<session>\n{sess.render_md()[-4000:]}\n</session>"
    resp = cli.chat.completions.create(
        model=mdl, messages=[{"role": "user", "content": prompt}],
        max_tokens=200, temperature=0.3)
    for line in resp.choices[0].message.content.splitlines():
        stripped = line.strip()
        if stripped.startswith(("-", "*", "•")):
            text = stripped.lstrip("-*• ").strip()
            if text and not text.upper().startswith("NONE"):
                store.remember(text)
