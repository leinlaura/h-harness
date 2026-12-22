//! Terminal presentation: banner, streaming text, tool blocks, meter.
use std::io::Write;
use std::time::Instant;

pub fn dim(s: &str) -> String {
    format!("\x1b[2m{s}\x1b[0m")
}

pub fn cyan(s: &str) -> String {
    format!("\x1b[36m{s}\x1b[0m")
}

pub fn info(msg: &str) {
    eprintln!("{}", dim(msg));
}

pub fn banner(mdl: &str, cwd: &str) {
    let short = short_name(mdl);
    eprintln!();
    eprintln!("\x1b[1;96m█\x1b[0m    \x1b[1mh\x1b[0m {}  ", dim("· minimal harness"));
    eprintln!("\x1b[1;96m█▀█\x1b[0m  {}", cyan(&short));
    eprintln!("\x1b[1;96m█ █\x1b[0m  {}", dim(&format!("{cwd} · / for commands")));
    eprintln!("{}", dim(&"─".repeat(60)));
}

pub fn fresh(mdl: &str, cwd: &str) {
    eprint!("\x1b[2J\x1b[H");
    banner(mdl, cwd);
}

pub fn short_name(mdl: &str) -> String {
    mdl.rsplit('/')
        .next()
        .unwrap_or(mdl)
        .split(':')
        .next()
        .unwrap_or(mdl)
        .trim_end_matches("-GGUF")
        .to_string()
}

/// Print a token to stderr (interactive chrome channel).
pub fn tok(t: &str) {
    eprint!("{t}");
    let _ = std::io::stderr().flush();
}

pub fn tool(cmd: &str, out: &str) {
    let tail: Vec<&str> = out.lines().collect();
    let tail = tail.iter().skip(tail.len().saturating_sub(12)).copied().collect::<Vec<_>>().join("\n");
    eprintln!("\n{} {}", cyan(&format!("$ {cmd}")), "");
    eprintln!("{}", dim(if tail.is_empty() { "(no output)" } else { &tail }));
}

pub fn status(mdl: &str, ctx: u64, t0: Instant) {
    let s = t0.elapsed().as_secs();
    info(&format!("ctx {}k · {}m{:02}s · {}", ctx / 1000, s / 60, s % 60, mdl));
}
