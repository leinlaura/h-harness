"""h — a minimal agent harness. `h` to talk, `h -p` for headless."""
import argparse
import os
import sys
import threading

from . import agent, store
from .ui import UI

COMMANDS = [
    ("/quit", "end the session"),
    ("/new", "start a fresh session"),
    ("/remember", "save text to memory"),
    ("/memory", "show memory file"),
    ("/status", "context + time meter"),
    ("/sessions", "list past sessions"),
    ("/help", "show commands"),
]
HELP = "\n".join(f"{c:<11} {d}" for c, d in COMMANDS)


def slash(line, ui, state):
    """Returns 'quit', 'new', or None (continue)."""
    cmd, _, arg = line.partition(" ")
    if cmd in ("/quit", "/exit", "/q"):
        return "quit"
    if cmd == "/new":
        return "new"
    if cmd == "/remember" and arg:
        store.remember(arg)
        ui.info(f"remembered: {arg}")
    elif cmd == "/memory":
        ui.info(store.MEMORY.read_text() if store.MEMORY.exists() else "(no memory yet)")
    elif cmd == "/status":
        ui.status(state["model"])
    elif cmd == "/sessions":
        lines = [f"{s.path.stem}  {s.first_prompt()[:60]}" for s in store.Session.all()[-10:]]
        ui.info("\n".join(lines) if lines else "(no past sessions)")
    else:
        ui.info(HELP)


def chat(cli, mdl, sess=None, first=None):
    ui, sess = UI(commands=COMMANDS), sess or store.Session.create()
    state = {"model": mdl}
    ui.banner(mdl, os.getcwd())
    messages = [{"role": "system", "content": agent.SYSTEM.format(cwd=os.getcwd(), mem=store.MEMORY)}]
    messages += sess.messages()
    pending = first
    try:
        while True:
            if pending is None:
                try:
                    pending = ui.ask()
                except (EOFError, KeyboardInterrupt):
                    break
            if not pending:
                pending = None
                continue
            if pending.startswith("/"):
                act = slash(pending, ui, state)
                pending = None
                if act == "quit":
                    break
                if act == "new":
                    ui.fresh(mdl, os.getcwd())
                    finish(cli, mdl, sess, ui, background=True)
                    sess = store.Session.create()
                    messages[:] = messages[:1]
                continue
            sess.log(k="user", text=pending)
            messages.append({"role": "user", "content": pending})
            agent.run(cli, mdl, messages, sess, ui)
            ui.status(mdl)
            pending = None
    except KeyboardInterrupt:
        pass
    finish(cli, mdl, sess, ui)


def finish(cli, mdl, sess, ui=None, background=False):
    """Log the session path, then fold the session into MEMORY.md.
    background=True distills in a thread (mid-session /new); the
    synchronous path shows a spinner so slow models don't look hung."""
    if not sess.events():
        return
    (ui or UI()).info(f"session → {sess.path}")

    def job():
        try:
            agent.distill(cli, mdl, sess)
        except Exception as e:
            (ui or UI()).info(f"memory distill skipped: {e}")

    if background:
        threading.Thread(target=job, daemon=True).start()
    else:
        with (ui or UI()).c.status("[dim]distilling memory…[/]", spinner="dots"):
            job()


def main():
    ap = argparse.ArgumentParser(prog="h", description=__doc__)
    ap.add_argument("cmd", nargs="?", help="sessions | show <id> | memory")
    ap.add_argument("arg", nargs="?")
    ap.add_argument("-p", "--prompt", help="headless: run this task and exit ('-' for stdin)")
    ap.add_argument("-c", "--continue", dest="cont", action="store_true", help="continue last session")
    a = ap.parse_args()

    if a.cmd == "sessions":
        for s in store.Session.all():
            print(f"{s.path.stem}  {s.first_prompt()[:60]}")
        return
    if a.cmd == "show":
        sess = store.Session.last() if not a.arg else store.Session(store.SESSIONS / f"{a.arg}.jsonl")
        if sess:
            print(sess.render_md())
        return
    if a.cmd == "memory":
        print(store.MEMORY.read_text() if store.MEMORY.exists() else "(no memory yet)")
        return

    cli = agent.client()
    mdl = agent.model(cli)

    if a.prompt:
        task = sys.stdin.read() if a.prompt == "-" else a.prompt
        sess = store.Session.last() if a.cont else store.Session.create()
        sess = sess or store.Session.create()
        messages = [{"role": "system", "content": agent.SYSTEM.format(cwd=os.getcwd(), mem=store.MEMORY)}]
        messages += sess.messages()
        sess.log(k="user", text=task)
        messages.append({"role": "user", "content": task})
        agent.run(cli, mdl, messages, sess, UI(headless=True))
        finish(cli, mdl, sess)
        return

    chat(cli, mdl, sess=store.Session.last() if a.cont else None)


if __name__ == "__main__":
    main()
