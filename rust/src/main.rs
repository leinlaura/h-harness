//! h — a minimal agent harness. `h` to talk, `h -p` for headless.
mod agent;
mod gui;
mod store;
mod ui;

use rustyline::completion::{Completer, Pair};
use rustyline::config::Configurer;
use rustyline::{Context, Editor, Helper, Highlighter, Hinter, Validator};
use serde_json::json;
use std::env;
use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::time::Instant;

/// println! panics on SIGPIPE (`h sessions | head`); ignore it instead.
fn out(s: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{s}");
}

const COMMANDS: &[(&str, &str)] = &[
    ("/quit", "end the session"),
    ("/new", "start a fresh session"),
    ("/remember", "save text to memory"),
    ("/memory", "show memory file"),
    ("/model", "list or switch model"),
    ("/status", "context + time meter"),
    ("/sessions", "list past sessions"),
    ("/help", "show commands"),
];

#[derive(Helper, Hinter, Highlighter, Validator)]
struct SlashHelper {
    commands: &'static [(&'static str, &'static str)],
    models: Vec<String>,
}

impl Completer for SlashHelper {
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> rustyline::Result<(usize, Vec<Pair>)> {
        let text = &line[..pos];
        if let Some(frag) = text.strip_prefix("/model ") {
            let start = pos - frag.len();
            return Ok((start, pairs(self.models.iter().filter(|m| m.starts_with(frag)))));
        }
        if text.starts_with('/') && !text.contains(' ') {
            return Ok((0, pairs(self.commands.iter().map(|(c, _)| *c).filter(|c| c.starts_with(text)))));
        }
        Ok((pos, vec![]))
    }
}

fn pairs(items: impl Iterator<Item = impl AsRef<str>>) -> Vec<Pair> {
    items.map(|s| Pair { display: s.as_ref().into(), replacement: s.as_ref().into() }).collect()
}

const USAGE: &str = "h — a minimal agent harness. `h` to talk, `h -p` for headless.

usage: h [-h] [-p PROMPT] [-c] [command]

commands:
  sessions              list past sessions
  show [id]             render a session as markdown (latest if omitted)
  memory                print the memory file
  gui                   open the web UI (H_GUI_PORT, default 7337)

options:
  -p, --prompt PROMPT   headless: run this task and exit ('-' for stdin)
  -c, --continue        continue the last session
  -h, --help            show this help";

fn help() -> String {
    COMMANDS.iter().map(|(c, d)| format!("{c:<11} {d}")).collect::<Vec<_>>().join("\n")
}

/// Returns "quit", "new", or None.
fn slash(line: &str, state: &mut State) -> Option<&'static str> {
    let (cmd, arg) = line.split_once(' ').map(|(c, a)| (c, a.trim())).unwrap_or((line, ""));
    match cmd {
        "/quit" | "/exit" | "/q" => Some("quit"),
        "/new" => Some("new"),
        "/remember" if !arg.is_empty() => {
            store::remember(arg);
            ui::info(&format!("remembered: {arg}"));
            None
        }
        "/memory" => {
            ui::info(&std::fs::read_to_string(store::memory_path()).unwrap_or_else(|_| "(no memory yet)".into()));
            None
        }
        "/status" => {
            ui::status(&state.model, state.ctx, state.t0);
            None
        }
        "/model" => {
            let cat = agent::catalog(&state.cli);
            if arg.is_empty() {
                let lines: Vec<String> = cat
                    .iter()
                    .map(|(id, st)| {
                        format!("{} {id}{}", if id == &state.model { '•' } else { ' ' },
                            if st != "loaded" { format!(" ({st})") } else { String::new() })
                    })
                    .collect();
                ui::info(&if lines.is_empty() { "(no models)".into() } else { lines.join("\n") });
            } else if let Some((id, st)) = cat.iter().find(|(id, _)| id.to_lowercase().contains(&arg.to_lowercase())) {
                state.model = id.clone();
                ui::info(&format!("model → {id}"));
                if st != "loaded" {
                    ui::info(&format!("loading {id}…"));
                    agent::warm(&state.cli, id);
                }
            } else {
                ui::info(&format!("no model matching '{arg}'"));
            }
            None
        }
        "/sessions" => {
            let lines: Vec<String> = store::Session::all()
                .iter()
                .rev()
                .take(10)
                .map(|s| format!("{}  {:.60}", s.id(), s.first_prompt()))
                .collect();
            ui::info(&if lines.is_empty() { "(no past sessions)".into() } else { lines.join("\n") });
            None
        }
        _ => {
            ui::info(&help());
            None
        }
    }
}

struct State {
    cli: reqwest::blocking::Client,
    model: String,
    ctx: u64,
    t0: Instant,
}

/// Write the session path, then fold the session into MEMORY.md.
/// background=true distills in a thread (mid-session /new).
fn finish(state: &State, sess: &store::Session, background: bool) {
    if sess.events().is_empty() {
        return;
    }
    ui::info(&format!("session → {}", sess.path.display()));
    let cli = state.cli.clone();
    let mdl = state.model.clone();
    let path = sess.path.clone();
    if background {
        std::thread::spawn(move || agent::distill(&cli, &mdl, &store::Session { path }));
    } else {
        eprint!("{}", ui::dim("distilling memory…\r"));
        agent::distill(&cli, &mdl, &store::Session { path });
        eprint!("{}", ui::dim("                     \r"));
    }
}

fn chat(cli: reqwest::blocking::Client, mdl: String, mut sess: store::Session) {
    let models: Vec<String> = agent::catalog(&cli).into_iter().map(|(id, _)| id).collect();
    let mut state = State { cli: cli.clone(), model: mdl.clone(), ctx: 0, t0: Instant::now() };
    let cwd = env::current_dir().unwrap().to_string_lossy().to_string();
    ui::banner(&mdl, &cwd);

    let mut rl = Editor::<SlashHelper, rustyline::history::FileHistory>::new().unwrap();
    rl.set_helper(Some(SlashHelper { commands: COMMANDS, models }));
    rl.set_completion_type(rustyline::CompletionType::List);
    let _ = rl.load_history(&store::history_path());

    let mut messages = vec![json!({"role": "system", "content": agent::system_prompt()})];
    messages.extend(sess.messages());

    loop {
        let line = match rl.readline("\x1b[1;36m❯ \x1b[0m") {
            Ok(l) => l.trim().to_string(),
            Err(_) => break, // Ctrl-C / Ctrl-D
        };
        if line.is_empty() {
            continue;
        }
        let _ = rl.add_history_entry(&line);
        if line.starts_with('/') {
            match slash(&line, &mut state) {
                Some("quit") => break,
                Some("new") => {
                    ui::fresh(&state.model, &cwd);
                    finish(&state, &sess, true);
                    sess = store::Session::create();
                    messages.truncate(1);
                    state.ctx = 0;
                    state.t0 = Instant::now();
                }
                _ => {}
            }
            continue;
        }
        sess.log(json!({"k": "user", "text": line}));
        messages.push(json!({"role": "user", "content": line}));
        let usage = agent::run(&state.cli, &state.model, &mut messages, &sess,
            |t| ui::tok(t),
            |cmd, out| ui::tool(cmd, out));
        eprintln!();
        if agent::INTERRUPTED.load(Ordering::SeqCst) {
            break;
        }
        if usage > 0 {
            state.ctx = usage;
        }
        ui::status(&state.model, state.ctx, state.t0);
    }
    let _ = rl.save_history(&store::history_path());
    finish(&state, &sess, false);
}

fn headless(cli: reqwest::blocking::Client, mdl: String, task: String, sess: store::Session) {
    let mut messages = vec![json!({"role": "system", "content": agent::system_prompt()})];
    messages.extend(sess.messages());
    sess.log(json!({"k": "user", "text": task}));
    messages.push(json!({"role": "user", "content": task}));
    agent::run(&cli, &mdl, &mut messages, &sess,
        |_| {},
        |cmd, out| ui::tool(cmd, out));
    // Print the last assistant reply (not a trailing tool-output message
    // if the step limit was hit).
    let last = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "assistant")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("");
    out(last);
    let state = State { cli, model: mdl, ctx: 0, t0: Instant::now() };
    finish(&state, &sess, false);
}

fn main() {
    // Ctrl-C sets a flag the agent checks between steps; a second
    // press during a stuck operation exits hard.
    let _ = ctrlc::set_handler(|| {
        if agent::INTERRUPTED.swap(true, Ordering::SeqCst) {
            agent::stop_service();
            std::process::exit(130);
        }
    });

    let args: Vec<String> = env::args().skip(1).collect();
    let first = args.first().map(String::as_str).unwrap_or("");

    // -h/--help anywhere, unless it's the value of -p/--prompt.
    if args.iter().enumerate().any(|(i, a)| {
        matches!(a.as_str(), "-h" | "--help")
            && !matches!(args.get(i.wrapping_sub(1)).map(String::as_str), Some("-p") | Some("--prompt"))
    }) {
        out(USAGE);
        return;
    }

    match first {
        "sessions" => {
            for s in store::Session::all() {
                out(&format!("{}  {:.60}", s.id(), s.first_prompt()));
            }
        }
        "show" => {
            let sess = match args.get(1) {
                Some(id) => store::Session { path: store::sessions_dir().join(format!("{id}.jsonl")) },
                None => store::Session::last().unwrap_or_else(|| store::Session::create()),
            };
            out(&sess.render_md());
        }
        "memory" => {
            out(&std::fs::read_to_string(store::memory_path()).unwrap_or_else(|_| "(no memory yet)".into()));
        }
        "gui" | "ui" => {
            let cli = agent::client();
            agent::ensure_server(&cli, |m| eprintln!("{m}"));
            let mdl = agent::model(&cli);
            gui::serve(cli, mdl);
        }
        _ => {
            let prompt = args
                .iter()
                .position(|a| a == "-p" || a == "--prompt")
                .and_then(|i| args.get(i + 1))
                .cloned()
                .or_else(|| {
                    args.iter().find_map(|a| {
                        a.strip_prefix("--prompt=").or_else(|| a.strip_prefix("-p=")).map(String::from)
                    })
                });
            let cont = args.iter().any(|a| a == "-c" || a == "--continue");

            let cli = agent::client();
            agent::ensure_server(&cli, |m| eprintln!("{m}"));
            let mdl = agent::model(&cli);

            if let Some(p) = prompt {
                let task = if p == "-" {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s).ok();
                    s
                } else {
                    p
                };
                let sess = if cont { store::Session::last().unwrap_or_else(store::Session::create) } else { store::Session::create() };
                headless(cli, mdl, task, sess);
            } else {
                let sess = if cont { store::Session::last().unwrap_or_else(store::Session::create) } else { store::Session::create() };
                chat(cli, mdl, sess);
            }
            agent::stop_service();
        }
    }
}
