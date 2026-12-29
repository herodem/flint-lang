//! Tests of the clean-up of values that borrow (Rust's drop check), and of borrows of
//! variables that have ended.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_drop_check_test_{}_{n}.fl", std::process::id()));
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


const DECLS: &str = r#"use std::heap::{List, Box};
use std::sync::Mutex;
struct Show { string<'a> t; }
impl Drop for Show { void fn drop(mut this) { println("[{0}]", this.t); } }
struct Num { &i32 r; }
impl Drop for Num { void fn drop(mut this) { println("num {0}", this.r); } }
struct Pair { Show a; i32 n; Show b; }
enum E { One(Show), Two, }
bool fn yes() { return true; }
Result<i32, string> fn may() { return Ok(1); }
own String fn str() { return String::from("hello hello hello hello"); }
own Show fn make(string t) { return Show { t = t }; }
own Result<String, i32> fn may2() { return Ok(own str()); }
struct My<T> { T v; }
impl<T> Drop for My<T> { void fn drop(mut this) { } }
"#;

/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

/// Checks the statements in `main`: `""` when they are fine, else a part of the error.
fn cases(list: &[(&str, &str)]) {
    for (body, expected) in list {
        let src = format!("{DECLS}void fn main() {{\n{body}\n}}\n");
        if expected.is_empty() {
            let (ok, _, err) = flint("check", &src);
            assert!(ok, "rejected: {body}\n{err}");
        } else {
            check_err(&src, &[expected]);
        }
    }
}

#[test]
fn order_of_declaration() {
    cases(&[
        (r#"s := own str(); a := own Show { t = s };"#, ""),
        (r#"z := 0; mut a := own Num { r = &z }; x := 5; a.r = &x;"#, "which ends before `"),
        (r#"Show a; s := own str(); a = own Show { t = s };"#, "which ends before `"),
        (r#"mut a := own make("x"); s := own str(); a = own make(s);"#, "which ends before `"),
        (r#"mut a := own Show { t = "x" }; s := own str(); a.t = s; a = own Show { t = "y" };"#, ""),
        (r#"mut a := own Show { t = "x" }; s := own str(); a.t = s; drop(own a);"#, ""),
        (r#"mut a := own Show { t = "x" }; s := own str(); a.t = s; if (yes()) { drop(own a); }"#, "which ends before `"),
        (r#"mut a := "x"; s := own str(); a = s; println("{0}", a);"#, ""),
        (r#"mut p := own Show { t = "x" }; q := own Show { t = "y" }; mut r := p; r = q; println("{0}", r.t);"#, ""),
    ]);
}

#[test]
fn leaving_early() {
    cases(&[
        (r#"mut a := own Show { t = "x" }; s := own str(); a.t = s; if (yes()) { return; } a = own Show { t = "y" };"#, "which ends before `"),
        (r#"mut a := own Show { t = "x" }; { s := own str(); a.t = s; }"#, "which ends before `"),
        (r#"mut a := own Show { t = "x" }; { s := own str(); a.t = s; } a = own Show { t = "y" };"#, "which ends before `"),
        (r#"mut a := own Show { t = "x" }; { s := own str(); a.t = s; a = own Show { t = "y" }; }"#, ""),
        (r#"mut a := own Show { t = "x" }; while (yes()) { s := own str(); a.t = s; if (yes()) { break; } a.t = "z"; }"#, "which ends before `"),
        (r#"while (yes()) { s := own str(); a := own Show { t = s }; if (yes()) { break; } }"#, ""),
        (r#"mut a := own Show { t = "x" }; for (s := own str(); yes(); ) { a.t = s; break; }"#, "which ends before `"),
        (r#"f := void fn() => { mut a := own Show { t = "x" }; s := own str(); a.t = s; }; f();"#, "which ends before `"),
    ]);
}

/// What owns a value with `Drop` cleans it up too.
#[test]
fn parts_with_drop() {
    cases(&[
        (r#"mut p := own Pair { a = Show { t = "x" }, n = 1, b = Show { t = "y" } }; s := own str(); p.a.t = s;"#, "which ends before `"),
        (r#"mut p := own Pair { a = Show { t = "x" }, n = 1, b = Show { t = "y" } }; s := own str(); p.a.t = s; drop(own p.a); drop(own p.b);"#, ""),
        (r#"mut e := E::Two; s := own str(); e = own E::One(Show { t = s });"#, "which ends before `"),
        (r#"mut Option<Show> e = None; s := own str(); e = own Some(Show { t = s });"#, "which ends before `"),
        (r#"mut e := own (Show { t = "x" }, 1); s := own str(); e = own (Show { t = s }, 1);"#, "which ends before `"),
        (r#"mut l := own Show { t = "x" }; s := own str(); l.t = s; f := move void fn() => { println("{0}", l.t); }; f();"#, "which ends before `"),
        // (`move` copies only the text `l.t`, like Rust 2021; here the closure takes all of `l`.)
        (r#"mut l := own Show { t = "x" }; s := own str(); l.t = s; f := void fn() => { drop(own l); }; f();"#, ""),
        (r#"s := own str(); l := own Show { t = s }; f := move void fn() => { println("{0}", l.t); }; f();"#, ""),
    ]);
}

/// The clean-up is a use: until then the source cannot be changed or given away.
#[test]
fn source_stays_borrowed() {
    cases(&[
        (r#"s := own str(); a := own Show { t = s }; drop(own s);"#, "cannot give away `s` because it is borrowed"),
        (r#"mut s := own str(); a := own Show { t = s }; s.append("x");"#, "cannot lend `s` for changing because it is borrowed"),
        (r#"mut s := own str(); a := own Show { t = s }; drop(own a); s.append("x");"#, ""),
        (r#"mut s := own str(); { a := own Show { t = s }; } s.append("x");"#, ""),
        (r#"mut x := 5; a := own Num { r = &x }; x = 6;"#, "cannot change `x` because it is borrowed"),
    ]);
}

#[test]
fn mutex_guard() {
    cases(&[
        (r#"mutex0 := own Mutex::new(1); mut g := own mutex0.lock().unwrap(); m := own Mutex::new(2); g = own m.lock().unwrap();"#, "which ends before `"),
        (r#"m := own Mutex::new(own str()); g := own m.lock().unwrap(); drop(own m);"#, "cannot give away `m` because it is borrowed"),
        (r#"m := own Mutex::new(1); mut g := own m.lock().unwrap(); *g += 1; println("{0}", *g);"#, ""),
    ]);
}

/// A type argument that borrows counts for `Box`, `List` and every generic type with `Drop`.
#[test]
fn generic_types_with_drop() {
    cases(&[
        (r#"mut l := own List<string>::new(); s := own str(); l.push(s); println("{0}", l.len());"#, "which ends before `"),
        (r#"mut s := own str(); mut l := own List<string>::new(); l.push(s); println("{0}", l.len()); s.append("x");"#, "cannot lend `s` for changing because it is borrowed"),
        (r#"mut l := own List<List<string>>::new(); s := own str(); l.push(own List<string>::new()); l[0].push(s);"#, "which ends before `"),
        (r#"mut l := own List<Show>::new(); s := own str(); l.push(Show { t = s });"#, "which ends before `"),
        (r#"mut l := own Box::new(own Show { t = "x" }); s := own str(); l.t = s;"#, "which ends before `"),
        (r#"mut l := own Box<string>::new("x"); s := own str(); l = own Box<string>::new(s); println("{0}", *l);"#, "which ends before `"),
        (r#"mut l := own My<string> { v = "x" }; s := own str(); l.v = s;"#, "which ends before `"),
        (r#"s := own str(); mut l := own List<string>::new(); l.push(s); println("{0}", l[0]);"#, ""),
    ]);
}

/// A borrow of a variable of the loop or of the arm ends with it.
#[test]
fn variables_that_ended() {
    cases(&[
        (r#"mut a := "x"; while (yes()) { s := own str(); a = s; if (yes()) { break; } a = "z"; } println("{0}", a);"#, "`a` borrows `s`, which no longer exists"),
        (r#"mut r := "x"; for (s := own str(); yes(); ) { r = s; break; } println("{0}", r);"#, "`r` borrows `s`, which no longer exists"),
        (r#"mut r := "x"; match (may2()) { Ok(s) => { r = s; } Err(e) => { } } println("{0}", r);"#, "`r` borrows `s`, which no longer exists"),
        (r#"match (may2()) { Ok(s) => { println("{0}", s); } Err(e) => { } }"#, ""),
    ]);
}

#[test]
fn try_may_leave() {
    let src = format!("{DECLS}Result<i32, string> fn work() {{\n    mut a := own Show {{ t = \"x\" }};\n    s := own str();\n    a.t = s;\n    n := try may();\n    a = own Show {{ t = \"y\" }};\n    return Ok(n);\n}}\nvoid fn main() {{ }}\n");
    check_err(&src, &["`a` borrows `s`, which ends before `a` is cleaned up", "declare `s` before `a`"]);
}
