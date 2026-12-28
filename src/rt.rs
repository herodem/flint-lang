//! The runtime functions of the standard library (`std::term`, `std::time`) in the
//! interpreter. Native programs get the same functions from the C runtime
//! (`flint_rt.c` in native.rs); `std` declares them as `extern "C" ... fn flint_...;`.

use super::*;
use std::io::Write;
#[cfg(unix)]
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();
static TERM: Mutex<Option<Saved>> = Mutex::new(None);
#[cfg(unix)]
static KEYS: Mutex<Option<Receiver<u8>>> = Mutex::new(None);

/// What `flint_term_start` changed, to put back at the end.
struct Saved {
    #[cfg(unix)]
    stty: Option<String>,
    #[cfg(windows)]
    modes: (u32, u32, u32),
}

impl Interpreter<'_> {
    /// Calls the runtime function `name` (the C name), or `None` when there is none.
    pub(super) fn runtime_fn(&mut self, name: &str, args: Vec<Value>) -> Option<Value> {
        let num = |i: usize| -> i128 {
            match deref(args[i].clone()) {
                Value::Int(v, _) => v,
                Value::UInt(v, _) => v as i128,
                Value::Bool(b) => b as i128,
                Value::Char(c) => c as i128,
                _ => 0,
            }
        };
        let mut out = std::io::stdout();
        let v = match name {
            "flint_term_start" => {
                term_start();
                Value::Void
            }
            "flint_term_stop" => {
                stop_terminal();
                Value::Void
            }
            "flint_term_write" => {
                if let Value::Str(s) = deref(args[0].clone()) {
                    let _ = out.write_all(s.as_bytes());
                }
                Value::Void
            }
            // There is one thread, and nobody waits.
            "flint_thread_id" => Value::UInt(1, Type::U64),
            "flint_thread_wake" | "flint_thread_yield" => Value::Void,
            "flint_term_flush" => {
                let _ = out.flush();
                Value::Void
            }
            "flint_term_clear" => {
                let _ = out.write_all(b"\x1b[2J\x1b[H");
                Value::Void
            }
            "flint_term_move" => {
                let _ = write!(out, "\x1b[{};{}H", num(1) + 1, num(0) + 1);
                Value::Void
            }
            "flint_term_cursor" => {
                let _ = out.write_all(if num(0) != 0 { b"\x1b[?25h" } else { b"\x1b[?25l" });
                Value::Void
            }
            "flint_term_color" => {
                let (fg, bg) = (num(0), num(1));
                let _ = out.write_all(b"\x1b[0m");
                if fg > 0 {
                    let _ = write!(out, "\x1b[{}m", if fg <= 8 { 29 + fg } else { 81 + fg });
                }
                if bg > 0 {
                    let _ = write!(out, "\x1b[{}m", if bg <= 8 { 39 + bg } else { 91 + bg });
                }
                Value::Void
            }
            "flint_term_key" => Value::Int(term_key() as i128, Type::I32),
            "flint_time_sleep" => {
                let ms = num(0);
                if ms > 0 {
                    std::thread::sleep(Duration::from_millis(ms as u64));
                }
                Value::Void
            }
            "flint_time_now" => Value::Int(START.get_or_init(Instant::now).elapsed().as_millis() as i128, Type::I64),
            _ => return self.fs_fn(name, &args),
        };
        Some(v)
    }
}

/// Puts the terminal back as it was (after the program ends, also after an error).
pub fn stop_terminal() {
    let Some(saved) = TERM.lock().ok().and_then(|mut t| t.take()) else { return };
    let mut out = std::io::stdout();
    let _ = out.write_all(b"\x1b[0m\x1b[?25h");
    let _ = out.flush();
    restore(saved);
}

#[cfg(unix)]
fn term_start() {
    use std::process::{Command, Stdio};
    let mut t = TERM.lock().unwrap();
    if t.is_some() {
        return;
    }
    let stty = Command::new("stty").arg("-g").stdin(Stdio::inherit()).output().ok().filter(|o| o.status.success());
    let stty = stty.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if stty.is_some() {
        let _ = Command::new("stty").args(["-icanon", "-echo"]).stdin(Stdio::inherit()).status();
    }
    *t = Some(Saved { stty });
    drop(t);
    // Keys come from a thread that waits for them; the program only looks whether one came.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut b = [0u8; 1];
        let mut input = std::io::stdin();
        while let Ok(1) = input.read(&mut b) {
            if tx.send(b[0]).is_err() {
                break;
            }
        }
    });
    *KEYS.lock().unwrap() = Some(rx);
    // Ctrl+C: put the terminal back first.
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    extern "C" fn on_signal(_: i32) {
        stop_terminal();
        std::process::exit(130);
    }
    unsafe {
        signal(2, on_signal as *const () as usize);
        signal(15, on_signal as *const () as usize);
    }
    let _ = std::io::stdout().write_all(b"\x1b[?25l");
}

#[cfg(unix)]
fn restore(saved: Saved) {
    if let Some(s) = saved.stty {
        let _ = std::process::Command::new("stty").arg(s).stdin(std::process::Stdio::inherit()).status();
    }
}

#[cfg(unix)]
fn term_key() -> i32 {
    let keys = KEYS.lock().unwrap();
    let Some(rx) = keys.as_ref() else { return -1 };
    let Ok(c) = rx.try_recv() else { return -1 };
    if c != 27 {
        return c as i32;
    }
    let next = |rx: &Receiver<u8>| match rx.recv_timeout(Duration::from_millis(5)) {
        Ok(b) => Some(b),
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
    };
    match next(rx) {
        Some(b'[') | Some(b'O') => {}
        _ => return 27,
    }
    match next(rx) {
        Some(b'A') => 1001,
        Some(b'B') => 1002,
        Some(b'D') => 1003,
        Some(b'C') => 1004,
        _ => -1,
    }
}

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetStdHandle(n: u32) -> isize;
        pub fn GetConsoleMode(h: isize, mode: *mut u32) -> i32;
        pub fn SetConsoleMode(h: isize, mode: u32) -> i32;
        pub fn GetConsoleOutputCP() -> u32;
        pub fn SetConsoleOutputCP(cp: u32) -> i32;
    }
    extern "C" {
        pub fn _kbhit() -> i32;
        pub fn _getch() -> i32;
    }
    pub const STD_INPUT: u32 = -10i32 as u32;
    pub const STD_OUTPUT: u32 = -11i32 as u32;
}

#[cfg(windows)]
fn term_start() {
    let mut t = TERM.lock().unwrap();
    if t.is_some() {
        return;
    }
    unsafe {
        let (out, inp) = (win::GetStdHandle(win::STD_OUTPUT), win::GetStdHandle(win::STD_INPUT));
        let (mut om, mut im) = (0u32, 0u32);
        win::GetConsoleMode(out, &mut om);
        win::GetConsoleMode(inp, &mut im);
        let cp = win::GetConsoleOutputCP();
        win::SetConsoleMode(out, om | 0x0004);
        win::SetConsoleOutputCP(65001);
        *t = Some(Saved { modes: (om, im, cp) });
    }
    let _ = std::io::stdout().write_all(b"\x1b[?25l");
}

#[cfg(windows)]
fn restore(saved: Saved) {
    unsafe {
        win::SetConsoleMode(win::GetStdHandle(win::STD_OUTPUT), saved.modes.0);
        win::SetConsoleMode(win::GetStdHandle(win::STD_INPUT), saved.modes.1);
        win::SetConsoleOutputCP(saved.modes.2);
    }
}

#[cfg(windows)]
fn term_key() -> i32 {
    unsafe {
        if win::_kbhit() == 0 {
            return -1;
        }
        let c = win::_getch();
        if c == 0 || c == 224 {
            return match win::_getch() {
                72 => 1001,
                80 => 1002,
                75 => 1003,
                77 => 1004,
                _ => -1,
            };
        }
        c
    }
}
