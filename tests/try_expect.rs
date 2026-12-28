//! Tests of `try` on an `Option` that keeps a borrow, of `.expect(message)` and of
//! variables of a slice type.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_tryexp_test_{}_{n}.fl", std::process::id()));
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


const S: &str = r#"use std::heap::List;
use std::heap::String;
struct S { List<i32> v; i32 n; }
impl S {
    Option<List<i32>> fn get(this) { if (this.n == 0) { return None; } return Some(this.v); }
    mut Option<List<i32>> fn getMut(mut this) { if (this.n == 0) { return None; } return Some(mut this.v); }
}
i32 fn first(List<i32> l) { return l[0]; }
void fn add(mut List<i32> l) { l.push(1); }
"#;

#[test]
fn try_gives_the_borrow() {
    let src = format!(
        r#"{S}
impl S {{
    Option<i32> fn total(this) {{
        l := try this.get();
        mut sum := (i32)l.len();
        foreach (x in l) {{ sum += x; }}
        foreach (x in try this.get()) {{ sum += x; }}
        return Some(sum + l[0] + (i32)(try this.get()).len() + first(try this.get()));
    }}
    Option<List<i32>> fn again(this) {{ l := try this.get(); return Some(l); }}
    Option<i32> fn twice(this) {{ o := this.get(); a := try o; b := try o; return Some(a[0] + b[1]); }}
    Option<i32> fn change(mut this) {{
        p := mut try this.getMut();
        p.push(7);
        add(mut try this.getMut());
        return Some((i32)this.v.len());
    }}
}}
Option<&i32> fn pick(&i32 a, bool y) {{ if (y) {{ return Some(a); }} return None; }}
Option<i32> fn deep(i32 a, bool y) {{ r := try pick(&a, y); return Some(*r + 1); }}
void fn main() {{
    mut s := own S {{ v = own List<i32>::of([3, 4]), n = 1 }};
    println("{{0}} {{1}} {{2}}", s.total().or(0), s.twice().or(0), s.again().unwrap().len());
    println("{{0}} {{1}}", s.change().or(0), s.v[2]);
    println("{{0}} {{1}}", deep(4, true).or(0), deep(4, false).or(0));
    s.n = 0;
    println("{{0}} {{1}}", s.total().or(-1), s.change().or(-1));
}}"#
    );
    assert_eq!(run_both(&src), "24 7 2\n4 7\n5 0\n-1 -1\n");
}

#[test]
fn try_errors() {
    for (body, want) in [
        ("l := try s.get(); s.v.push(1); return Some(l[0]);", "cannot lend `s` for changing because it is borrowed"),
        ("l := try s.get(); l.push(1); return None;", "cannot call `push` on `l`"),
        ("(try s.get()).push(1); return None;", "`push` changes `this`"),
        ("l := try s.getMut(); l.push(1); return None;", "must be marked `mut`"),
        ("l := mut try s.get(); return None;", "does not give a borrow for changing"),
        ("o := own s.getMut(); l := mut try o; k := mut try o; l.push(1); return None;", "`o` was given away"),
    ] {
        check_err(&format!("{S} Option<i32> fn f(mut S s) {{ {body} }} void fn main() {{}}"), &[want]);
    }
}

#[test]
fn expect_gives_the_value() {
    let out = run_both(
        r#"use std::heap::String;
Result<i32, string> fn half(i32 a) { if (a % 2 == 1) { return Err("odd"); } return Ok(a / 2); }
own Option<String> fn name(bool y) { if (y) { return Some(own String::from("Ann")); } return None; }
string fn msg() { println("made"); return "m"; }
void fn main() {
    Option<i32> a = Some(3);
    println("{0} {1}", a.expect("no a"), half(8).expect("not even"));
    n := own name(true).expect(msg());
    println("{0}", n);
}"#,
    );
    assert_eq!(out, "3 4\nmade\nAnn\n");
}

/// The text and the exit code are the same in both back ends.
#[test]
fn expect_stops_the_program() {
    let items = r#"use std::heap::String;
Result<i32, string> fn half(i32 a) { if (a % 2 == 1) { return Err("odd"); } return Ok(a / 2); }
own Result<i32, String> fn owned() { return Err(own String::from("deep")); }
Result<i32, i32> fn code() { return Err(7); }
Option<i32> fn none() { return None; }
"#;
    for (call, want) in [
        (r#"none().expect("no value")"#, "panic: no value (the value is `None`)"),
        (r#"none().expect(who)"#, "panic: Bob (the value is `None`)"),
        (r#"half(5).expect("bad")"#, "panic: bad (the result is the error `odd`)"),
        (r#"owned().expect("bad")"#, "panic: bad (the result is the error `deep`)"),
        (r#"code().expect("bad")"#, "panic: bad (the result is the error `7`)"),
    ] {
        let src = format!("{items}void fn main() {{ who := \"Bob\"; println(\"{{0}}\", who); println(\"{{0}}\", {call}); }}");
        for cmd in ["run --interp", "run"] {
            let (ok, out, err) = flint(cmd, &src);
            assert!(!ok && out == "Bob\n", "{cmd} {call}: {out}\n{err}");
            assert!(err.contains(want), "{cmd} {call}: expected `{want}` in:\n{err}");
            assert!(!err.contains("runs in the interpreter"), "{err}");
        }
    }
}

#[test]
fn variables_of_a_slice_type() {
    let out = run_both(
        r#"use std::heap::List;
i32 fn sum(i32[] p) { mut s := 0; foreach (x in p) { s += x; } return s; }
void fn main() {
    mut list := own List<i32>::of([1, 2]);
    arr := [4, 5, 6];
    i32[] p = list;
    i32[] q = arr;
    mut i32[] r = list;
    println("{0} {1} {2}", sum(p), sum(q), sum(r));
    r = arr;
    println("{0} {1}", r.len, r[2]);
    r = arr[1..$];
    println("{0} {1}", r.len, r[0]);
    i32[] late;
    late = list;
    println("{0}", late[1]);
    list.push(9);
    println("{0}", list.len());
}"#,
    );
    assert_eq!(out, "3 15 3\n3 6\n2 5\n2\n3\n");
    check_err("use std::heap::List; void fn main() { mut l := own List<i32>::of([1]); i32[] p = l; l.push(2); println(\"{0}\", p[0]); }", &["cannot lend `l` for changing because it is borrowed"]);
}
