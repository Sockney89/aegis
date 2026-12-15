//! Terminal styling for the `aegis` front-end.
//!
//! Colour is opt-in by terminal: piped/captured output stays plain so scripts
//! and tests keep byte-identical text. `--color` wins over `AEGIS_COLOR`, which
//! wins over `NO_COLOR`/`TERM=dumb`/TTY detection.

use std::env;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

static STYLED: AtomicBool = AtomicBool::new(false);

pub fn init(mode: Option<&str>) {
    let styled = resolve(mode);
    STYLED.store(styled, Ordering::Relaxed);
    if styled {
        enable_vt();
    }
}

pub fn styled() -> bool {
    STYLED.load(Ordering::Relaxed)
}

fn resolve(mode: Option<&str>) -> bool {
    match mode {
        Some("always") => return true,
        Some("never") => return false,
        Some("auto") | None => {}
        Some(other) => {
            eprintln!("error: invalid --color value '{}' (want auto|always|never)", other);
            std::process::exit(2);
        }
    }
    if let Some(v) = env::var_os("AEGIS_COLOR") {
        match v.to_string_lossy().as_ref() {
            "always" => return true,
            "never" => return false,
            _ => {}
        }
    }
    if env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if env::var_os("TERM").map(|t| t == "dumb").unwrap_or(false) {
        return false;
    }
    io::stdout().is_terminal()
}

fn paint_with(on: bool, code: &str, s: &str) -> String {
    if on {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}

fn paint(code: &str, s: &str) -> String {
    paint_with(styled(), code, s)
}

pub fn bold(s: &str) -> String { paint("1", s) }
pub fn dim(s: &str) -> String { paint("2", s) }
pub fn cyan(s: &str) -> String { paint("36", s) }
pub fn green(s: &str) -> String { paint("32", s) }
pub fn yellow(s: &str) -> String { paint("33", s) }
pub fn red(s: &str) -> String { paint("31", s) }

pub fn heading(s: &str) -> String {
    paint("1;36", &s.to_uppercase())
}

pub fn ok(msg: &str) {
    println!("{} {}", green("ok"), msg);
}

pub fn warn(msg: &str) {
    println!("{} {}", yellow("!"), msg);
}

pub fn error(msg: &str) {
    eprintln!("{} {}", red(&bold("error:")), msg);
}

/// Removes ANSI SGR sequences; used by tests.
#[allow(dead_code)]
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

#[cfg(windows)]
fn enable_vt() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n: u32) -> isize;
        fn GetConsoleMode(h: isize, m: *mut u32) -> i32;
        fn SetConsoleMode(h: isize, m: u32) -> i32;
    }
    const STD_OUTPUT: u32 = -11i32 as u32;
    const STD_ERROR: u32 = -12i32 as u32;
    const ENABLE_VT: u32 = 0x0004;
    unsafe {
        for which in [STD_OUTPUT, STD_ERROR] {
            let h = GetStdHandle(which);
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) != 0 {
                SetConsoleMode(h, mode | ENABLE_VT);
            }
        }
    }
}

#[cfg(not(windows))]
fn enable_vt() {}

/// A tiny terminal spinner. In non-styled output it prints nothing, so piped
/// logs stay unchanged.
pub struct Spinner {
    stop: Option<Arc<AtomicBool>>,
    handle: Option<JoinHandle<()>>,
}

impl Spinner {
    pub fn start(label: &str) -> Self {
        if !styled() {
            return Spinner { stop: None, handle: None };
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let label = label.to_string();
        let handle = std::thread::spawn(move || {
            const FRAMES: [char; 4] = ['|', '/', '-', '\\'];
            let mut i = 0usize;
            let mut out = io::stdout();
            while !flag.load(Ordering::Relaxed) {
                let _ = write!(out, "\r{} {} ", FRAMES[i % FRAMES.len()], label);
                let _ = out.flush();
                i += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = write!(out, "\r{}\r", " ".repeat(label.len() + 3));
            let _ = out.flush();
        });
        Spinner { stop: Some(stop), handle: Some(handle) }
    }

    pub fn finish(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if let Some(flag) = self.stop.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_when_not_styled() {
        assert_eq!(paint_with(false, "1", "x"), "x");
    }

    #[test]
    fn ansi_when_styled() {
        assert_eq!(paint_with(true, "1", "x"), "\x1b[1mx\x1b[0m");
    }

    #[test]
    fn strip_roundtrip() {
        let s = paint_with(true, "36", "hello");
        assert_eq!(strip_ansi(&s), "hello");
        assert!(s.contains('\x1b'));
    }
}
