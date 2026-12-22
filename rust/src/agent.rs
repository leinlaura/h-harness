//! The agent: one bash tool expressed as fenced blocks the model emits.
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::env;
use std::io::Read;
use std::path::PathBuf;
use std::process::{exit, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::store;

const MAX_OUT: usize = 6000;
const BASH_TIMEOUT: u64 = 120;
const NUDGE_AT: usize = 15;
const MAX_STEPS: usize = 25;

const SYSTEM: &str = "You are h, an agent in a terminal at {cwd}. To act, emit bash in a fenced block:

```sh
command
```

Its output returns to you as a user message. Anything outside a block is shown to the user. One step at a time: run, read the output, decide next.

Rules:
- Stay in {cwd} unless asked. Quote paths with spaces. Non-interactive commands only — no editors, pagers, sudo, or anything that waits for input. Chain independent commands with &&.
- On your first step, read {mem} and ./H.md if they exist — they hold what you have learned about this user and project.
- When you learn a durable preference (style, tooling, conventions), append one line to {mem} via bash. Keep it under 60 lines.
- Prefer acting over narrating. When the task is done, give a short summary with no code blocks.";

const DISTILL: &str = "Below is your memory file and a finished session. Output ONLY new durable preferences or project facts worth adding — markdown bullets, one per line, at most 8. If the session taught nothing worth keeping, output the single word NONE.";

pub fn system_prompt() -> String {
    SYSTEM
        .replace("{cwd}", &env::current_dir().unwrap().to_string_lossy())
        .replace("{mem}", &store::memory_path().to_string_lossy())
}

pub fn base() -> String {
    env::var("H_BASE").unwrap_or_else(|_| "http://localhost:9931/v1".into())
}

fn root() -> String {
    base().trim_end_matches('/').trim_end_matches("/v1").to_string()
}

pub fn client() -> Client {
    Client::new()
}

/// Every model the server can serve: (id, status).
/// llama's router exposes rich status on /models; plain OpenAI-compatible
/// servers only have /v1/models — try both.
pub fn catalog(cli: &Client) -> Vec<(String, String)> {
    for url in [format!("{}/models", root()), format!("{}/models", base())] {
        let Ok(v) = cli.get(&url).send().and_then(|r| r.json::<Value>()) else { continue };
        if let Some(ms) = v["data"].as_array() {
            return ms
                .iter()
                .map(|m| {
                    (
                        m["id"].as_str().unwrap_or("").to_string(),
                        m["status"]["value"].as_str().unwrap_or("loaded").to_string(),
                    )
                })
                .collect();
        }
    }
    vec![]
}

fn llama_bin() -> Option<PathBuf> {
    if let Ok(p) = env::var("H_LLAMA") {
        return Some(PathBuf::from(p));
    }
    for dir in env::var("PATH").unwrap_or_default().split(':') {
        let p = PathBuf::from(dir).join("llama");
        if p.is_file() {
            return Some(p);
        }
    }
    let p = PathBuf::from(env::var("HOME").unwrap_or_default()).join("llama.cpp/build/bin/llama");
    p.is_file().then_some(p)
}

/// Bring up the llama service (llama serve's router) if unreachable.
pub fn ensure_server<F: Fn(&str)>(cli: &Client, info: F) {
    let healthy = || {
        cli.get(format!("{}/models", base()))
            .send()
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    };
    if healthy() {
        return;
    }
    let Some(bin) = llama_bin() else {
        eprintln!("h: llama service down and no `llama` binary found — set H_LLAMA=/path/to/llama");
        exit(1);
    };
    info("starting llama service…");
    let _ = Command::new(bin)
        .args(["service", "start"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    for _ in 0..50 {
        if healthy() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    eprintln!("h: llama service failed to start");
    exit(1);
}

pub fn model(cli: &Client) -> String {
    if let Ok(m) = env::var("H_MODEL") {
        return m;
    }
    let cat = catalog(cli);
    cat.iter()
        .find(|(_, s)| s == "loaded")
        .or_else(|| cat.first()) // unloaded: router autoloads on first request
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| {
            eprintln!("h: no models cached — `llama download -hf <model>` first");
            exit(1);
        })
}

/// Trigger the router's autoload with a throwaway request.
pub fn warm(cli: &Client, mdl: &str) {
    let body = json!({
        "model": mdl,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1,
    });
    let _ = cli.post(format!("{}/chat/completions", base())).json(&body).send();
}

/// Fenced ```sh / ```bash blocks, extracted from model output.
pub fn sh_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut pos = 0;
    while let Some(open) = text[pos..].find("```").map(|i| pos + i) {
        let Some(le) = text[open + 3..].find('\n').map(|i| open + 3 + i) else { break };
        let lang = text[open + 3..le].trim();
        if lang == "sh" || lang == "bash" {
            if let Some(close) = text[le + 1..].find("```").map(|i| le + 1 + i) {
                blocks.push(text[le + 1..close].trim().to_string());
                pos = close + 3;
                continue;
            }
        }
        pos = le + 1;
    }
    blocks
}

/// Stream a completion; on_tok fires per token. Returns (text, prompt_tokens).
pub fn stream<F: FnMut(&str)>(cli: &Client, mdl: &str, messages: &[Value], mut on_tok: F) -> (String, u64) {
    let body = json!({
        "model": mdl,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    let mut resp = match cli.post(format!("{}/chat/completions", base())).json(&body).send() {
        Ok(r) => r,
        Err(e) => return (format!("[request failed: {e}]"), 0),
    };
    let (mut text, mut prompt_tokens, mut buf) = (String::new(), 0u64, String::new());
    let mut chunk = [0u8; 8192];
    loop {
        match resp.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                while let Some(i) = buf.find("\n\n") {
                    let event: String = buf.drain(..i + 2).collect();
                    for data in event.lines().filter_map(|l| l.strip_prefix("data:").map(str::trim)) {
                        if data == "[DONE]" {
                            continue;
                        }
                        let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                        if let Some(d) = v["choices"][0]["delta"]["content"].as_str() {
                            text.push_str(d);
                            on_tok(d);
                        }
                        if let Some(u) = v["usage"]["prompt_tokens"].as_u64() {
                            prompt_tokens = u;
                        }
                    }
                }
            }
        }
    }
    (text, prompt_tokens)
}

pub fn bash(cmd: &str) -> String {
    let (tx, rx) = mpsc::channel();
    let cmd = cmd.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(Command::new("sh").arg("-c").arg(&cmd).output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(BASH_TIMEOUT)) {
        Ok(Ok(o)) => {
            let mut s = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).trim().to_string();
            if !o.status.success() {
                s += &format!("\n[exit {}]", o.status.code().unwrap_or(-1));
            }
            s
        }
        Ok(Err(e)) => format!("[exec failed: {e}]"),
        Err(_) => format!("[timed out after {BASH_TIMEOUT}s]"),
    };
    if out.len() > MAX_OUT {
        let mut t = out[..MAX_OUT].to_string();
        t.push_str("\n…[truncated]");
        t
    } else if out.is_empty() {
        "(no output)".into()
    } else {
        out
    }
}

/// Reply → execute any sh blocks → feed output back. Ends when the model
/// answers with no blocks, or MAX_STEPS is hit.
pub fn run<F, G>(cli: &Client, mdl: &str, messages: &mut Vec<Value>, sess: &store::Session, mut on_tok: F, mut on_tool: G) -> u64
where
    F: FnMut(&str),
    G: FnMut(&str, &str),
{
    let mut steps = 0;
    loop {
        let (text, usage) = stream(cli, mdl, messages, &mut on_tok);
        sess.log(json!({"k": "asst", "text": text}));
        messages.push(json!({"role": "assistant", "content": text}));
        let blocks = sh_blocks(&text);
        if blocks.is_empty() {
            return usage;
        }
        steps += blocks.len();
        if steps >= MAX_STEPS {
            eprintln!("\x1b[2mstep limit ({MAX_STEPS}) reached — stopping\x1b[0m");
            return usage;
        }
        if steps >= NUDGE_AT {
            messages.push(json!({"role": "user", "content":
                "You have run many commands. Reply with your final answer now — no more code blocks."}));
        }
        for cmd in blocks {
            let out = bash(&cmd);
            on_tool(&cmd, &out);
            sess.log(json!({"k": "out", "cmd": cmd, "out": out}));
            messages.push(json!({"role": "user", "content": format!("`{cmd}` output:\n```\n{out}\n```")}));
        }
    }
}

/// Post-session: append new learnings to MEMORY.md (fast, bounded).
pub fn distill(cli: &Client, mdl: &str, sess: &store::Session) {
    let old = std::fs::read_to_string(store::memory_path()).unwrap_or_else(|_| "(empty)".into());
    let md = sess.render_md();
    let tail = &md[md.len().saturating_sub(4000)..];
    let prompt = format!("{DISTILL}\n\n<memory>\n{old}\n</memory>\n\n<session>\n{tail}\n</session>");
    let body = json!({
        "model": mdl,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 200,
        "temperature": 0.3,
    });
    let Ok(resp) = cli
        .post(format!("{}/chat/completions", base()))
        .json(&body)
        .send()
        .and_then(|r| r.json::<Value>())
    else {
        return;
    };
    let Some(text) = resp["choices"][0]["message"]["content"].as_str() else { return };
    for line in text.lines() {
        let s = line.trim();
        if s.starts_with('-') || s.starts_with('*') || s.starts_with('•') {
            let t = s.trim_start_matches(['-', '*', '•', ' ']).trim();
            if !t.is_empty() && !t.to_uppercase().starts_with("NONE") {
                store::remember(t);
            }
        }
    }
}
