//! `using (p := ...) { .x = 1; }` blocks.


const TAG: &str = "using";

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn strip(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a one-file program: (success, stdout, stderr).
fn run_mode(src: &str, interp: bool) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_{}_test_{}_{n}", TAG, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.arg("run");
    if interp {
        cmd.arg("--interp");
    }
    let out = cmd.arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (with clang) natively: both must
/// succeed with the same output; gives the output.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run_mode(src, true);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(src, false);
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
        assert!(nok, "native run failed:\n{nerr}");
        assert_eq!(out, nout, "native output differs");
    }
    out
}

/// A program that runs into a runtime error (in both): the interpreter's stderr.
#[allow(dead_code)]
fn run_fails(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected a runtime error");
    if have_clang() {
        let (nok, _, nerr) = run_mode(src, false);
        assert!(!nok, "expected a native runtime error");
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
    }
    err
}

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}

const NOISY: &str = r#"
struct Noisy { i32 id; }
impl Drop for Noisy { void fn drop(mut this) { println("{0}", "drop " + this.id.toString()); } }
"#;

const PLAYER: &str = r#"
struct P { i32 x; i32 y; i32 hp; }
impl P {
    void fn heal(mut this, i32 n) { this.hp += n; }
    i32 fn sum(this) { return this.x + this.y; }
}
"#;

#[test]
fn members_with_a_leading_dot() {
    let out = run_ok(&format!("{PLAYER}{}", r#"
void fn main() {
    mut player := own P { x = 0, y = 0, hp = 1 };
    using (mut p := mut player) {
        .x = 10;
        .y += 20;
        .hp++;
        .heal(5);
        println("{0}", .sum());
        println("{0}", p.hp);
    }
    println("{0}", player.hp);
    using (q := player) {
        if (.x > 5) { println("{0}", .x + .y); }
    }
}
"#));
    assert_eq!(out, "30\n7\n7\n30\n");
}

#[test]
fn using_ends_its_value() {
    let out = run_ok(&format!("{NOISY}{}", r#"
void fn main() {
    using (n := own Noisy { id = 1 }) {
        println("{0}", .id);
    }
    println("after");
    for (mut i := 0; i < 3; i++) {
        using (n := own Noisy { id = 10 + i }) {
            if (i == 1) { continue; }
            println("body");
        }
    }
}
"#));
    assert_eq!(out, "1\ndrop 1\nafter\nbody\ndrop 10\ndrop 11\nbody\ndrop 12\n");
}

#[test]
fn using_with_a_lock_and_nested() {
    let out = run_ok(&format!("{PLAYER}{}", r#"
use std::sync::Mutex;
use std::heap::{Box, List};
static Mutex<List<i32>> DATA = own Mutex::new(own List<i32>::new());
void fn main() {
    mut player := own P { x = 4, y = 0, hp = 1 };
    using (mut p := mut player) {
        using (mut d := own DATA.lock().unwrap()) {
            n := .len();
            .push((i32)n);
            .push(p.x);
        }
        .x = 1;
    }
    using (g := own DATA.lock().unwrap()) {
        println("{0}", .len());
        println("{0}", g[1]);
    }
    using (mut b := own Box::new(own P { x = 1, y = 2, hp = 3 })) {
        .x = 7;
        println("{0}", .sum());
    }
    using (P t = own P { x = 2, y = 3, hp = 0 }) {
        println("{0}", .sum());
    }
}
"#));
    assert_eq!(out, "2\n4\n9\n5\n");
}

#[test]
fn using_errors() {
    let err = check_err(&format!("{PLAYER}{}", r#"
void fn main() {
    mut q := P { x = 1, y = 0, hp = 0 };
    .x = 5;
}
"#));
    assert!(err.contains("leading `.` needs a `using` block"), "{err}");
    let err = check_err(&format!("{PLAYER}{}", r#"
void fn main() {
    mut q := P { x = 1, y = 0, hp = 0 };
    using (q) { }
}
"#));
    assert!(err.contains("`using` needs a named variable"), "{err}");
    let err = check_err(&format!("{PLAYER}{}", r#"
void fn main() {
    using (p := P { x = 1, y = 0, hp = 0 }) { }
    println("{0}", p.x);
}
"#));
    assert!(err.contains("cannot find variable `p`"), "{err}");
}
