//! A block of its own `{ ... }` and `drop(own x)`: values end earlier.


const TAG: &str = "blocks";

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

#[test]
fn block_ends_its_variables() {
    let out = run_ok(&format!("{NOISY}{}", r#"
void fn main() {
    a := own Noisy { id = 1 };
    {
        b := own Noisy { id = 2 };
        x := 5;
        println("{0}", x);
    }
    println("after");
    for (mut i := 0; i < 3; i++) {
        {
            n := own Noisy { id = 10 + i };
            if (i == 1) { continue; }
            if (i == 2) { break; }
            println("body");
        }
    }
    println("end");
}
"#));
    assert_eq!(out, "5\ndrop 2\nafter\nbody\ndrop 10\ndrop 11\ndrop 12\nend\ndrop 1\n");
}

#[test]
fn block_variables_are_not_visible_after() {
    let err = check_err(r#"
void fn main() {
    {
        y := 2;
    }
    println("{0}", y);
}
"#);
    assert!(err.contains("cannot find variable `y`"), "{err}");
}

#[test]
fn drop_ends_a_value_now() {
    let out = run_ok(&format!("{NOISY}{}", r#"
use std::heap::Box;
void fn main() {
    a := own Noisy { id = 1 };
    b := own Noisy { id = 2 };
    drop(own a);
    println("between");
    bx := own Box::new(own Noisy { id = 3 });
    drop(own bx);
    println("end");
}
"#));
    assert_eq!(out, "drop 1\nbetween\ndrop 3\nend\ndrop 2\n");
}

#[test]
fn block_and_drop_unlock_a_mutex() {
    let out = run_ok(r#"
use std::sync::Mutex;
static Mutex<i32> COUNT = own Mutex::new(0);
void fn main() {
    {
        mut g := own COUNT.lock().unwrap();
        *g += 5;
        println("{0}", COUNT.isLocked());
    }
    println("{0}", COUNT.isLocked());
    mut g := own COUNT.lock().unwrap();
    *g += 1;
    drop(own g);
    println("{0}", COUNT.isLocked());
    h := own COUNT.lock().unwrap();
    println("{0}", *h);
}
"#);
    assert_eq!(out, "true\nfalse\nfalse\n6\n");
}

#[test]
fn dropped_variable_cannot_be_used() {
    let err = check_err(r#"
use std::sync::Mutex;
static Mutex<i32> COUNT = own Mutex::new(0);
void fn main() {
    mut g := own COUNT.lock().unwrap();
    drop(own g);
    *g = 1;
    h := own COUNT.lock().unwrap();
    drop(h);
}
"#);
    assert!(err.contains("`g` was given away"), "{err}");
    assert!(!err.contains("own g.copy()"), "a guard cannot be copied:\n{err}");
    assert!(err.contains("write `own h`"), "{err}");
}

#[test]
fn own_drop_function_wins() {
    let out = run_ok(r#"
void fn drop(i32 x) { println("{0}", x * 2); }
void fn main() {
    drop(4);
}
"#);
    assert_eq!(out, "8\n");
}
