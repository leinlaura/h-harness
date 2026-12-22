"""Terminal presentation: streaming markdown, tool panels, meter."""
import time
from rich.console import Console
from rich.live import Live
from rich.markdown import Markdown
from rich.panel import Panel
from rich.table import Table
from rich.text import Text
from prompt_toolkit import PromptSession
from prompt_toolkit.completion import Completer, Completion
from prompt_toolkit.history import FileHistory
from prompt_toolkit.shortcuts import CompleteStyle
from prompt_toolkit.styles import Style

from . import store

STYLE = Style.from_dict({
    "prompt": "bold ansicyan",
    "bottom-toolbar": "bg:#1e1e1e #888888",
    "completion-menu": "bg:#1e1e1e #cccccc",
    "completion-menu.completion.current": "bg:#005f87 #ffffff",
    "completion-menu.meta": "bg:#1e1e1e #707070 italic",
    "completion-menu.meta.current": "bg:#005f87 #d0d0d0 italic",
})

LOGO = Text("█\n█▀█\n█ █", style="bold bright_cyan")


class SlashCompleter(Completer):
    """Type / to see every command; filters as you type."""

    def __init__(self, commands, models=()):
        self.commands = commands
        self.models = models

    def get_completions(self, document, _):
        text = document.text_before_cursor
        if text.startswith("/model "):
            frag = text[len("/model "):]
            for m in self.models:
                if m.startswith(frag):
                    yield Completion(m, start_position=-len(frag), display_meta="model")
        elif text.startswith("/") and " " not in text:
            for cmd, desc in self.commands:
                if cmd.startswith(text):
                    yield Completion(cmd, start_position=-len(text), display_meta=desc)


class UI:
    def __init__(self, headless=False, commands=(), models=()):
        self.c = Console(stderr=True, highlight=False)
        self.headless = headless
        self.t0 = time.time()
        self.ctx = 0
        self._prompt = None
        self._commands = commands
        self._models = models
        self.mdl = ""

    def set_model(self, mdl):
        self.mdl = mdl.split("/")[-1].split(":")[0].removesuffix("-GGUF")

    def banner(self, mdl, cwd):
        self.set_model(mdl)
        info = Text.assemble(
            ("h", "bold"), (" · minimal harness\n", "dim"),
            (self.mdl, "cyan"), ("\n", ""),
            (f"{cwd} · ", "dim"), ("/ for commands", "dim italic"),
        )
        grid = Table.grid(padding=(0, 2))
        grid.add_row(LOGO, info)
        self.c.print()
        self.c.print(grid)
        self.c.rule(style="dim")

    def fresh(self, mdl, cwd):
        """Wipe the screen and meter, show the banner — for /new."""
        self.c.clear()
        self.t0 = time.time()
        self.ctx = 0
        self.banner(mdl, cwd)

    def ask(self):
        if self._prompt is None:
            self._prompt = PromptSession(
                history=FileHistory(str(store.HISTORY)),
                completer=SlashCompleter(self._commands, self._models),
                complete_while_typing=True,
                complete_style=CompleteStyle.MULTI_COLUMN,
                style=STYLE,
            )
        self.c.rule(style="dim")
        s = int(time.time() - self.t0)
        bar = f" {self.mdl or 'h'} · ctx {self.ctx//1000}k · {s//60}m{s%60:02d}s "
        return self._prompt.prompt([("class:prompt", "❯ ")], bottom_toolbar=bar).strip()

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
