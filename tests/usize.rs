//! Tests of `usize` lengths and indexes, integer literals typed by their use, checkedSub and saturatingSub.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_usize_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(cmd.split(' '))
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let strip = |b: &[u8]| {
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
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}


fn run_ok(src: &str) -> String {
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let out = run_ok(src);
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, native, err) = flint("run", src);
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
    out
}

/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

/// Runs the program in the interpreter (and natively); it must fail with `expected`.
fn run_fails(src: &str, expected: &str) {
    let (ok, _, err) = flint("run --interp", src);
    assert!(!ok, "program did not fail");
    assert!(err.contains(expected), "expected `{expected}` in:\n{err}");
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, _, err) = flint("run", src);
        assert!(!ok, "native program did not fail");
        assert!(err.contains(expected), "expected `{expected}` in native:\n{err}");
    }
}

#[test]
fn lengths_and_indexes_are_usize() {
    let out = run_both(
        r#"
usize fn count(i32[] s) { return s[0..$].len; }
void fn main() {
    i32[3] a = [1, 2, 3];
    println("{0}", count(a[0..<0]));
    println("{0}", count(a));
    mut sum := 0;
    for (mut i := 0; i < a.len; i++) { sum += a[i]; }
    println("{0}", sum);
    foreach (i in 0..<a.len) { println("{0}", a[a.len - 1 - i]); }
    println("{0}", a[$]);
    s := "abc";
    usize n = s.len();
    println("{0}", n);
}
"#,
    );
    assert_eq!(out, "0\n3\n6\n3\n2\n1\n3\n3\n");
}

#[test]
fn literal_variable_takes_its_type_from_its_use() {
    let out = run_both(
        r#"
void fn main() {
    mut n := 0;
    u64 big = 7;
    n = big;
    k := 3;
    u8 b = k;
    mut i := 0;
    i32[4] a = [5, 6, 7, 8];
    while (i < a.len) { i++; }
    println("{0} {1} {2} {3}", n, b, i, a[i - 1]);
    j := 1;
    println("{0}", j + 1);
}
"#,
    );
    assert_eq!(out, "7 3 4 8\n2\n");
}

#[test]
fn index_must_be_usize() {
    check_err(
        r#"
void fn main() {
    i32[3] a = [1, 2, 3];
    i32 i = 1;
    println("{0}", a[i]);
}
"#,
        &["an index must be `usize`, this is `i32`", "a[(usize)i]"],
    );
}

#[test]
fn going_below_zero_stops_the_program() {
    run_fails(
        r#"
void fn main() {
    i32[1] a = [1];
    usize n = a.len - 1;
    println("{0}", n - 1);
}
"#,
        "overflow",
    );
}

#[test]
fn checked_and_saturating_sub() {
    let out = run_both(
        r#"
void fn main() {
    usize n = 0;
    println("{0}", n.checkedSub(1));
    println("{0}", n.saturatingSub(1));
    println("{0}", ((usize)5).checkedSub(2));
    i8 x = -100;
    println("{0}", x.checkedSub(100));
    println("{0}", x.saturatingSub(100));
    println("{0}", x.saturatingSub(-100));
    i32 big = 2147483647;
    println("{0}", big.saturatingSub(-1));
}
"#,
    );
    assert_eq!(out, "None\n0\nSome(3)\nNone\n-128\n0\n2147483647\n");
}

#[test]
fn enum_index_and_count_are_usize() {
    let out = run_both(
        r#"
enum Color { Red, Green, Blue }
void fn main() {
    string[3] names = ["red", "green", "blue"];
    c := Color::Blue;
    println("{0}", names[c.index()]);
    usize n = Color::count();
    println("{0}", n);
}
"#,
    );
    assert_eq!(out, "blue\n3\n");
}
