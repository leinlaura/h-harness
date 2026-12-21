"""Terminal presentation: streaming markdown, tool panels, meter."""
import time
from rich.console import Console
from rich.live import Live
from rich.markdown import Markdown
from rich.panel import Panel
from rich.text import Text
from prompt_toolkit import PromptSession
from prompt_toolkit.completion import Completer, Completion
from prompt_toolkit.history import FileHistory

from . import store


class SlashCompleter(Completer):
    """Type / to see every command; filters as you type."""

    def __init__(self, commands):
        self.commands = commands

    def get_completions(self, document, _):
        text = document.text_before_cursor
        if text.startswith("/") and " " not in text:
            for cmd, desc in self.commands:
                if cmd.startswith(text):
                    yield Completion(cmd, start_position=-len(text), display_meta=desc)


class UI:
    def __init__(self, headless=False, commands=()):
        self.c = Console(stderr=True, highlight=False)
        self.headless = headless
        self.t0 = time.time()
        self.ctx = 0
        self._prompt = None
        self._commands = commands

    def ask(self):
        if self._prompt is None:
            self._prompt = PromptSession(
                history=FileHistory(str(store.HISTORY)),
                completer=SlashCompleter(self._commands),
                complete_while_typing=True,
            )
        return self._prompt.prompt("\n❯ ").strip()

    def reply(self, events):
        """Consume the stream; render markdown live. Returns (text, usage)."""
        text, usage = "", None
        with Live(Text("…", style="dim"), console=self.c, refresh_per_second=10) as live:
            for ev in events:
                if ev[0] == "tok":
                    text += ev[1]
                    live.update(Markdown(text))
                else:
                    _, text, usage, _ = ev
            live.update(Markdown(text))
        if usage:
            self.ctx = usage.prompt_tokens
        if self.headless:
            print(text)  # final answer → stdout
        return text, usage

    def tool(self, cmd, out):
        tail = "\n".join(out.splitlines()[-12:])
        self.c.print(Panel(tail or "(no output)", title=f"[cyan]$ {cmd}",
                           title_align="left", border_style="dim", style="dim"))

    def status(self, mdl):
        s = int(time.time() - self.t0)
        self.c.print(f"[dim]ctx {self.ctx//1000}k · {s//60}m{s%60:02d}s · {mdl}[/]")

    def info(self, msg):
        self.c.print(f"[dim]{msg}[/]")
