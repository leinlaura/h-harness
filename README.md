# h

A minimal agent harness: one bash tool, memory the model keeps itself.

`h` is a small terminal agent that talks to a local [llama.cpp](https://github.com/ggml-org/llama.cpp) router (`llama serve`) over its OpenAI-compatible API. The agent has a single tool — bash — expressed as fenced code blocks the model emits, and it maintains its own long-term memory in a plain `MEMORY.md` file.

The repo contains two parallel implementations of the same tool; pick one:

|                 | Python (`python/`)            | Rust (`rust/`)                |
| --------------- | ----------------------------- | ----------------------------- |
| Package         | `h-harness` (`pyproject.toml`)| `h-harness` (`Cargo.toml`)    |
| Binary          | `h`                           | `h`                           |
| Deps            | openai, rich, prompt-toolkit  | reqwest, serde_json, rustyline, chrono, ctrlc |

## What it does

- **Agent loop** — the model replies; any ```` ```bash ````/```` ```sh ```` blocks in the reply are executed locally and the output is fed back. The loop ends when the model answers with no commands. Commands time out after 120 s and output is truncated to 6 KB.
- **llama.cpp integration** — connects to the router at `http://localhost:9931/v1` (`H_BASE`). If the service is unreachable, `h` runs `llama service start` itself and stops it on exit (a service you started is left alone).
- **Self-maintained memory** — after each session, `h` distills durable preferences and project facts into `MEMORY.md` (at most ~8 bullets, appended in the background on `/new`). `/remember <text>` writes a fact manually.
- **Sessions** — append-only JSONL event logs under `~/.h/sessions/`; rendered to a readable `<id>.md` transcript on demand.
- **Three front-ends** — an interactive terminal UI (streaming markdown, tool panels, context/time meter), a tiny web UI (`h gui`), and a headless mode (`h -p`).

## Requirements

- A `llama` binary (llama.cpp ≥ a version with `llama serve`), found via `H_LLAMA`, `PATH`, or `~/llama.cpp/build/bin/llama`. The router must serve at least one model.
- Python ≥ 3.10 **or** a Rust toolchain.

## Install

```sh
# Python
pip install ./python          # or: uv pip install ./python

# Rust
cargo install --path rust     # or: cargo build --release --manifest-path rust/Cargo.toml
```

## Usage

```
h                    interactive chat
h -p "task"          headless: run this task and exit ('-' reads stdin)
h -c                 continue the last session
h sessions           list past sessions
h show [id]          render a session as markdown (latest if omitted)
h memory             print the memory file
h gui                open the web UI (H_GUI_PORT, default 7337)
```

Slash commands in the interactive UI:

```
/quit                end the session
/new                 start a fresh session (memory distills in background)
/remember <text>     save text to memory
/memory              show memory file
/model [name]        list router models, or switch to one (autoloads if needed)
/status              context + time meter
/sessions            list past sessions
/help                show commands
```

## Configuration

| Env var      | Default                              | Purpose                                    |
| ------------ | ------------------------------------ | ------------------------------------------ |
| `H_BASE`     | `http://localhost:9931/v1`           | llama.cpp router URL                        |
| `H_KEY`      | `local`                              | API key sent to the router                  |
| `H_LLAMA`    | (auto-detect)                        | path to the `llama` binary                  |
| `H_MODEL`    | (first loaded model)                 | model override                              |
| `H_HOME`     | nearest ancestor `.h/`, else `~/.h`  | session + memory store                      |
| `H_GUI_PORT` | `7337`                               | web UI port                                 |

## Data

State lives in a `.h/` directory: `sessions/*.jsonl` (event logs, the source of truth), `MEMORY.md` (durable facts), and `history` (prompt history). `mkdir .h` inside a repo gives that project its own sessions and memory — this repo has one.

## Layout

```
python/h/    Python implementation (agent, store, terminal UI, web GUI, CLI)
rust/src/    Rust port of the same five components
web/         index.html — chat frontend served by `h gui`
.h/          this repo's own memory and sessions
```

## License

MIT
