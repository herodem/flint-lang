//! Tests of `copy struct` (opt-in copying) and plain structs, which are never
//! copied implicitly, whatever their fields.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_copy_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] })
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
    let (ok, out, err) = flint("run", src);
    assert!(ok, "program failed:\n{err}");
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

#[allow(dead_code)]
fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn copy_struct_is_copied() {
    let out = run_ok(
        r#"copy struct Vector2 { f64 x; f64 y; }
void fn main() {
    mut a := Vector2 { x = 1.0, y = 2.0 };
    b := a;
    a.x = 5.0;
    println("{0}", b.x);
    println("{0}", a.x);
}"#,
    );
    assert_eq!(out, "1\n5\n");
}

#[test]
fn plain_struct_of_numbers_is_borrowed_not_copied() {
    // `q := p` borrows even though `P` has only numbers.
    check_err(
        "struct P { i32 x; } void fn main() { mut p := own P { x = 1 }; q := p; p.x = 2; println(\"{0}\", q.x); }",
        &["cannot change `p` because it is borrowed"],
    );
    check_err(
        "struct P { i32 x; } void fn take(own P a) {} void fn main() { p := own P { x = 1 }; take(own p); println(\"{0}\", p.x); }",
        &["`p` was given away", "own p.copy()"],
    );
}

#[test]
fn changing_a_borrowed_struct_suggests_copy() {
    check_err(
        "struct P { i32 x; } void fn main() { p := own P { x = 1 }; mut q := p; q.x = 2; }",
        &[
            "`q` is a read-only borrow",
            "a plain struct is never copied by itself",
            "mut q := own p.copy();",
            "q := mut p;",
        ],
    );
}

#[test]
fn explicit_copy_of_a_plain_struct() {
    let out = run_ok(
        r#"struct P { i32 x; string s; }
void fn main() { a := own P { x = 1, s = "a" }; mut b := own a.copy(); b.x = 2; println("{0}", a.x); println("{0}", b.x); }"#,
    );
    assert_eq!(out, "1\n2\n");
}

#[test]
fn copy_struct_field_must_be_copy() {
    check_err(
        "copy struct P { i32 x; String s; } void fn main() { }",
        &["field `s` has type `String`, which is not copy", "`P` is a `copy struct`"],
    );
    check_err(
        "struct N { i32 a; } copy struct P { N n; } void fn main() { }",
        &["field `n` has type `N`, which is not copy", "mark `N` as `copy struct` too"],
    );
    check_err(
        "copy struct P { (i32, String) t; } void fn main() { }",
        &["which is not copy"],
    );
}

#[test]
fn nested_copy_structs_and_tuples() {
    let out = run_ok(
        r#"copy struct Line { Vector2 a; (i32, bool) t; }
copy struct Vector2 { f64 x; f64 y; }
void fn main() {
    mut l := Line { a = Vector2 { x = 1.0, y = 2.0 }, t = (3, true) };
    m := l;
    l.a.x = 9.0;
    println("{0}", m.a.x);
}"#,
    );
    assert_eq!(out, "1\n");
}

#[test]
fn copy_struct_needs_no_own() {
    check_err(
        "copy struct P { i32 x; } void fn take(own P p) {} void fn main() { p := P { x = 1 }; take(own p); }",
        &["`own` is not needed"],
    );
}
