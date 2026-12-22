//! Persistence: append-only JSONL sessions + MEMORY.md under .h/.
//! Same format as the Python implementation — one shared store.
use serde_json::{json, Value};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static HOME: OnceLock<PathBuf> = OnceLock::new();

fn find_home() -> PathBuf {
    if let Ok(h) = env::var("H_HOME") {
        return PathBuf::from(h);
    }
    // Nearest ancestor containing .h/, else ~/.h
    if let Ok(mut d) = env::current_dir() {
        loop {
            if d.join(".h").is_dir() {
                return d.join(".h");
            }
            if !d.pop() {
                break;
            }
        }
    }
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| ".".into())).join(".h")
}

pub fn home() -> &'static PathBuf {
    HOME.get_or_init(find_home)
}

pub fn sessions_dir() -> PathBuf {
    home().join("sessions")
}

pub fn memory_path() -> PathBuf {
    home().join("MEMORY.md")
}

pub fn history_path() -> PathBuf {
    home().join("history")
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

/// One conversation. The .jsonl event log is the source of truth;
/// render_md() produces a readable view on demand (`h show`).
pub struct Session {
    pub path: PathBuf,
}

impl Session {
    pub fn create() -> Self {
        let _ = fs::create_dir_all(sessions_dir());
        let name = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
        Session { path: sessions_dir().join(format!("{name}.jsonl")) }
    }

    fn list() -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(sessions_dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
    }

    pub fn last() -> Option<Session> {
        Self::list().last().map(|p| Session { path: p.clone() })
    }

    pub fn all() -> Vec<Session> {
        Self::list().into_iter().map(|p| Session { path: p }).collect()
    }

    pub fn log(&self, ev: Value) {
        let mut e = ev;
        e["ts"] = json!(now());
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{}", serde_json::to_string(&e).unwrap());
        }
    }

    pub fn events(&self) -> Vec<Value> {
        File::open(&self.path)
            .map(|f| {
                BufReader::new(f)
                    .lines()
                    .filter_map(|l| l.ok())
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| serde_json::from_str(&l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn id(&self) -> String {
        self.path.file_stem().unwrap().to_string_lossy().to_string()
    }

    pub fn first_prompt(&self) -> String {
        self.events()
            .iter()
            .find(|e| e["k"] == "user")
            .and_then(|e| e["text"].as_str().map(String::from))
            .unwrap_or_default()
    }

    /// Rebuild an OpenAI-style message list for resume.
    pub fn messages(&self) -> Vec<Value> {
        let mut msgs = Vec::new();
        for e in self.events() {
            match e["k"].as_str().unwrap_or("") {
                "user" => msgs.push(json!({"role": "user", "content": e["text"]})),
                "asst" => msgs.push(json!({"role": "assistant", "content": e["text"]})),
                "out" => msgs.push(json!({"role": "user", "content":
                    format!("`{}` output:\n```\n{}\n```", e["cmd"].as_str().unwrap_or(""), e["out"].as_str().unwrap_or(""))})),
                _ => {}
            }
        }
        msgs
    }

    /// The readable transcript, rendered on demand.
    pub fn render_md(&self) -> String {
        let mut out = format!("# {}\n", self.id());
        for e in self.events() {
            match e["k"].as_str().unwrap_or("") {
                "user" => out.push_str(&format!("\n**you** — {}\n", e["text"].as_str().unwrap_or(""))),
                "asst" => out.push_str(&format!("\n**h** — {}\n", e["text"].as_str().unwrap_or(""))),
                "out" => out.push_str(&format!(
                    "\n```console\n$ {}\n{}\n```\n",
                    e["cmd"].as_str().unwrap_or(""),
                    e["out"].as_str().unwrap_or("")
                )),
                _ => {}
            }
        }
        out
    }
}

pub fn remember(text: &str) {
    let _ = fs::create_dir_all(home());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(memory_path()) {
        let _ = writeln!(f, "- {text}");
    }
}
