//! A panic cleans up what the functions it leaves own; `std::panic` catches it.


const TAG: &str = "panics";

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

const D: &str = r#"
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.n); } }
"#;

/// A program that ends with a panic: its output (the same in both) and the exit code 1.
fn run_panics(src: &str) -> (String, String) {
    let src = format!("{D}{src}");
    let (ok, out, err) = run_mode(&src, true);
    assert!(!ok && !err.contains("error(s) found"), "expected a panic:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(&src, false);
        assert!(!nok, "expected a native panic");
        assert_eq!(out, nout, "native output differs:\n{nerr}");
    }
    (out, err)
}

#[test]
fn a_panic_drops_what_the_functions_own() {
    let (out, err) = run_panics(r#"
void fn f(i32 x) { d := own D { n = 2 }; if (x > 0) { panic("boom"); } println("{0}", d.n); }
void fn main() { a := own D { n = 1 }; f(1); println("{0}", a.n); }
"#);
    assert_eq!(out, "drop 2\ndrop 1\n");
    assert!(err.contains("boom"), "{err}");
}

#[test]
fn a_panic_drops_finished_arguments_and_the_rest_of_a_struct() {
    let (out, _) = run_panics(r#"
own D fn mk(i32 n) { if (n == 9) { panic("nine"); } return D { n = n }; }
struct Two { D a; D b; }
void fn take(own D a, own D b, own D c) { println("no"); }
void fn main() {
    x := own mk(1);
    t := own Two { a = own mk(3), b = own mk(4) };
    take(own x, own t.a, own mk(9));
}
"#);
    let mut lines: Vec<&str> = out.lines().collect();
    lines.sort();
    assert_eq!(lines, ["drop 1", "drop 3", "drop 4"], "each value is cleaned up once");
}

#[test]
fn a_panic_in_drop_cleans_up_the_rest() {
    let (out, _) = run_panics(r#"
struct Bad { D d; }
impl Drop for Bad { void fn drop(mut this) { println("bad"); panic("in drop"); } }
void fn main() { z := own D { n = 7 }; b := own Bad { d = D { n = 1 } }; drop(own b); println("no {0}", z.n); }
"#);
    assert_eq!(out, "bad\ndrop 1\ndrop 7\n");
}

#[test]
fn catch_unwind_gives_the_result_or_the_message() {
    let out = run_ok(&format!("use std::panic;{D}{}", r#"
i32 fn deep(i32 n) { d := own D { n = n }; if (n == 0) { panic("bottom {0}", d.n); } return deep(n - 1); }
void fn main() {
    s := own String::from("abc");
    a := own panic::catchUnwind(i64 fn() => 5);
    println("{0}", a.unwrap());
    b := own panic::catchUnwind(move own String fn() => { return s.copy(); });
    println("{0}", b.unwrap());
    c := own panic::catchUnwind(void fn() => { println("hi"); });
    println("{0}", c.isOk());
    e := own panic::catchUnwind(i32 fn() => deep(2));
    match (e) { Ok(n) => { println("{0}", n); } Err(p) => { println("caught: {0} / {1}", p.message(), p); } }
    k := own D { n = 50 };
    i32[] v = [1, 2, 3];
    usize i = 1;
    f := own panic::catchUnwind(move i32 fn() => { m := own k; println("k {0}", m.n); return v[i + 5]; });
    println("{0}", f.isErr());
    g := own panic::catchUnwind(void fn() => {
        h := own panic::catchUnwind(void fn() => { panic("inner"); });
        println("{0}", h.isErr());
        panic("outer");
    });
    match (g) { Ok(_) => { println("no"); } Err(p) => { println("{0}", p); } }
}
"#));
    assert_eq!(out, "5\nabc\nhi\ntrue\ndrop 0\ndrop 1\ndrop 2\ncaught: bottom 0 / bottom 0\nk 50\ndrop 50\ntrue\ntrue\nouter\n");
}

#[test]
fn void_may_be_a_type_argument() {
    let out = run_ok(r#"
struct W<T> { T a; i32 b; }
own W<T> fn w<T>(own T fn() f) { return W<T> { a = own f(), b = 3 }; }
own T fn call<T, F>(own F f) where F : own T FnOnce() { return f(); }
void fn hello() { println("hello"); }
void fn main() {
    x := own w(hello);
    println("{0}", x.b);
    call(void fn() => { println("hi"); });
    println("{0}", call(i64 fn() => 5));
}
"#);
    assert_eq!(out, "hello\n3\nhi\n5\n");
}
