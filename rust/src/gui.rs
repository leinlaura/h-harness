//! `h gui` — the same agent behind a tiny localhost page. Hand-rolled HTTP,
//! one embedded HTML file, chat streamed back as NDJSON. No new deps.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::{agent, store};

const INDEX: &str = include_str!("../../web/index.html");

struct Shared {
    sess: store::Session,
    messages: Vec<Value>,
    model: String,
    ctx: u64,
}

pub fn serve(cli: reqwest::blocking::Client, mdl: String) {
    let port: u16 = std::env::var("H_GUI_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(7337);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("h gui: cannot bind port {port}: {e}");
            std::process::exit(1);
        }
    };
    let url = format!("http://localhost:{port}");
    eprintln!("h gui → {url}");
    let _ = Command::new("xdg-open").arg(&url).spawn();

    let shared = Arc::new(Mutex::new(Shared {
        sess: store::Session::create(),
        messages: vec![json!({"role": "system", "content": agent::system_prompt()})],
        model: mdl,
        ctx: 0,
    }));
    for conn in listener.incoming().flatten() {
        let (st, c) = (Arc::clone(&shared), cli.clone());
        std::thread::spawn(move || handle(conn, st, c));
    }
}

fn read_request(s: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut head = Vec::with_capacity(512);
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).ok()? == 0 || head.len() > 16_384 {
            return None;
        }
        head.push(b[0]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut parts = head.lines().next()?.split_whitespace();
    let (method, path) = (parts.next()?.to_string(), parts.next()?.to_string());
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length:").or_else(|| l.strip_prefix("content-length:")))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).ok()?;
    Some((method, path, body))
}

fn send(s: &mut TcpStream, ctype: &str, body: &str) {
    let h = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(h.as_bytes());
    let _ = s.write_all(body.as_bytes());
}

fn send_json(s: &mut TcpStream, v: &Value) {
    send(s, "application/json", &v.to_string());
}

fn emit(w: &mut TcpStream, v: &Value) {
    let _ = w.write_all(format!("{v}\n").as_bytes());
    let _ = w.flush();
}

/// Fold the outgoing session into MEMORY.md on a worker (CLI's background finish).
fn distill_bg(cli: &reqwest::blocking::Client, mdl: &str, sess: &store::Session) {
    if sess.events().is_empty() {
        return;
    }
    let (c, m, p) = (cli.clone(), mdl.to_string(), sess.path.clone());
    std::thread::spawn(move || agent::distill(&c, &m, &store::Session { path: p }));
}

fn body_json(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

fn handle(mut s: TcpStream, st: Arc<Mutex<Shared>>, cli: reqwest::blocking::Client) {
    let Some((method, path, body)) = read_request(&mut s) else { return };
    match (method.as_str(), path.as_str()) {
        ("GET", "/") => send(&mut s, "text/html", INDEX),

        ("GET", "/api/state") => {
            let g = st.lock().unwrap();
            send_json(&mut s, &json!({"model": g.model, "ctx": g.ctx, "session": g.sess.id()}));
        }

        ("GET", "/api/models") => {
            let cat: Vec<Value> = agent::catalog(&cli)
                .iter()
                .map(|(id, st)| json!({"id": id, "status": st}))
                .collect();
            send_json(&mut s, &json!(cat));
        }

        ("GET", "/api/sessions") => {
            let list: Vec<Value> = store::Session::all()
                .iter()
                .rev()
                .take(50)
                .map(|s| json!({"id": s.id(), "prompt": s.first_prompt()}))
                .collect();
            send_json(&mut s, &json!(list));
        }

        ("GET", "/api/memory") => {
            let t = std::fs::read_to_string(store::memory_path()).unwrap_or_else(|_| "(no memory yet)".into());
            send(&mut s, "text/plain", &t);
        }

        ("POST", "/api/model") => {
            let arg = body_json(&body)["id"].as_str().unwrap_or("").to_lowercase();
            let cat = agent::catalog(&cli);
            let found = cat.iter().find(|(id, _)| id.to_lowercase().contains(&arg));
            let mut g = st.lock().unwrap();
            match found {
                Some((id, status)) => {
                    g.model = id.clone();
                    if status != "loaded" {
                        agent::warm(&cli, id);
                    }
                    send_json(&mut s, &json!({"model": g.model}));
                }
                None => send_json(&mut s, &json!({"err": format!("no model matching '{arg}'")})),
            }
        }

        ("POST", "/api/new") => {
            let mut g = st.lock().unwrap();
            distill_bg(&cli, &g.model.clone(), &g.sess);
            g.sess = store::Session::create();
            g.messages.truncate(1);
            g.ctx = 0;
            send_json(&mut s, &json!({"session": g.sess.id()}));
        }

        ("POST", "/api/load") => {
            let id = body_json(&body)["id"].as_str().unwrap_or("").to_string();
            let sess = store::Session { path: store::sessions_dir().join(format!("{id}.jsonl")) };
            if id.is_empty() || !sess.path.exists() {
                send(&mut s, "application/json", "{\"err\":\"no such session\"}");
                return;
            }
            let events = sess.events();
            let messages = sess.messages();
            let mut g = st.lock().unwrap();
            distill_bg(&cli, &g.model.clone(), &g.sess);
            g.sess = sess;
            g.messages.truncate(1);
            g.messages.extend(messages);
            g.ctx = 0;
            send_json(&mut s, &json!({"session": g.sess.id(), "events": events}));
        }

        ("POST", "/api/chat") => {
            let text = body_json(&body)["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() {
                send_json(&mut s, &json!({"err": "empty"}));
                return;
            }
            agent::INTERRUPTED.store(false, Ordering::SeqCst);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n",
            );
            let Ok(w) = s.try_clone() else { return };
            let w = std::cell::RefCell::new(w);
            let mut g = st.lock().unwrap();
            g.sess.log(json!({"k": "user", "text": text}));
            g.messages.push(json!({"role": "user", "content": text}));
            let Shared { sess, messages, model, .. } = &mut *g;
            let usage = agent::run(
                &cli,
                model,
                messages,
                sess,
                |t| emit(&mut w.borrow_mut(), &json!({"k": "tok", "t": t})),
                |c, o| emit(&mut w.borrow_mut(), &json!({"k": "tool", "cmd": c, "out": o})),
            );
            let mut w = w.into_inner();
            if usage > 0 {
                g.ctx = usage;
            }
            emit(&mut w, &json!({"k": "done", "ctx": g.ctx, "session": g.sess.id()}));
        }

        ("POST", "/api/interrupt") => {
            agent::INTERRUPTED.store(true, Ordering::SeqCst);
            send_json(&mut s, &json!({"ok": true}));
        }

        _ => send(&mut s, "text/plain", "not found"),
    }
}
