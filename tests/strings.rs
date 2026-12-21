//! Tests of text: built-in `string` (borrowed or static text, like Rust `str`)
//! and `String` (own text on the heap, imported into every file), `Printable`
//! with `write` and `Writer`, and formatting in `print` and `panic`.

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

/// Runs a one-file program (its folder has no `std`, so the std next to the
/// compiler is used): (success, stdout, stderr).
fn run(src: &str) -> (bool, String, String) {
    run_with(src, &[])
}

fn run_with(src: &str, flags: &[&str]) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_str_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").args(flags).arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs a program that must succeed and free all its heap memory.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run(src);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    out
}

fn run_err(src: &str) -> String {
    let (ok, _, err) = run(src);
    assert!(!ok, "expected an error");
    err
}

fn check(src: &str, flags: &[&str]) -> String {
    let (ok, _, err) = run_with(src, flags);
    assert!(!ok, "expected an error");
    err
}

#[test]
fn new_text_is_a_string_on_the_heap() {
    let out = run_ok(r#"
void fn main() {
    n := 42;
    t := own n.toString();
    println("{0}", t.len());
    mut s := own String::from("a");
    s += "b";
    s = s + "c" + n.toString();
    println("{0}", s);
    f := own string::format("{0:F2}", 3.14159);
    println("{0}", f);
    println("{0}", f == "3.14");
    println("{0}", s > "abc");
    println("{0}", "a" < s);
}
"#);
    assert_eq!(out, "2\nabc42\n3.14\ntrue\ntrue\ntrue\n");
}

#[test]
fn a_string_param_reads_both() {
    let out = run_ok(r#"
void fn greet(string name) { println("Hello, {0}!", name); }
void fn main() {
    s := own String::from("Jan");
    greet(s);
    greet("Eva");
}
"#);
    assert_eq!(out, "Hello, Jan!\nHello, Eva!\n");
}

#[test]
fn a_string_fn_may_return_a_literal() {
    let out = run_ok(r#"
struct Dog { i32 age; }
string fn label(bool big) { return big ? "big" : "small"; }
string fn sound(Dog d) { return "woof"; }
void fn main() { println("{0}", label(true)); println("{0}", sound(Dog { age = 1 })); }
"#);
    assert_eq!(out, "big\nwoof\n");
}

#[test]
fn a_string_cannot_hold_new_text() {
    let err = run_err("void fn main() { n := 1; string s = own n.toString(); }");
    assert!(err.contains("expected `string`, found `String`"), "{err}");
    assert!(err.contains("declare it as `String`"), "{err}");
    let err = run_err("void fn main() { s := \"a\"; t := own s.copy(); }");
    assert!(err.contains("a `string` is borrowed text and cannot be copied"), "{err}");
    assert!(err.contains("String::from(s)"), "{err}");
}

#[test]
fn printable_writes_into_a_writer() {
    let out = run_ok(r#"
struct Point { i32 x; i32 y; }
impl Printable for Point {
    void fn write(this, mut Writer out) { out.format("({0}, {1})", this.x, this.y); }
}
enum Level { Low, High }
impl Printable for Level {
    void fn write(this, mut Writer out) {
        match (this) {
            Low => { out.write("low"); }
            High => { out.write("HIGH"); }
        }
    }
}
void fn main() {
    p := own Point { x = 1, y = 2 };
    println("{0}", p);
    ps := own [Point { x = 1, y = 2 }, Point { x = 1, y = 2 }];
    println("{0}", ps);
    println("{0}", Level::High);
    t := own p.toString();
    println("{0} has {1} letters", t, t.len());
}
"#);
    assert_eq!(out, "(1, 2)\n[(1, 2), (1, 2)]\nHIGH\n(1, 2) has 6 letters\n");
}

#[test]
fn old_to_string_impl_is_explained() {
    let err = run_err(r#"
struct P { i32 x; }
impl Printable for P { own String fn toString(this) { return string::format("{0}", this.x); } }
void fn main() { }
"#);
    assert!(err.contains("`Printable` has the method `write`, not `toString`"), "{err}");
}

#[test]
fn print_and_panic_format() {
    let (ok, out, err) = run("void fn main() { println(\"{0} + {1} = {2}\", 1, 2, 3); panic(\"bad value {0}\", 7); }");
    assert!(!ok);
    assert_eq!(out, "1 + 2 = 3\n");
    assert!(err.contains("bad value 7"), "{err}");
}

#[test]
fn without_heap_text_is_only_printed() {
    let out = {
        let (ok, out, err) = run_with("void fn main() { x := 5; println(\"x = {0}\", x); }", &["--no-heap"]);
        assert!(ok, "{err}");
        out
    };
    assert_eq!(out, "x = 5\n");
    let err = check("void fn main() { x := 5; t := own x.toString(); }", &["--no-heap"]);
    assert!(err.contains("the heap is turned off (`--no-heap`)"), "{err}");
}

#[test]
fn strings_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/strings.fl")).unwrap();
    let out = run_ok(&src);
    assert_eq!(out, "Hello, Eva!\nHello, Janek!\n5\n(3, 4)\n(3, 4) has 6 characters\nbig\nahoj!\npi    |  3.14\n");
}

#[test]
fn no_new_text_while_compiling() {
    let err = run_err("static String S = own string::format(\"a{0}\", 1);\nvoid fn main() { }");
    assert!(err.contains("`string::format` is not a `const fn`, so it cannot be called in the value of a `static`"), "{err}");
    let out = run_ok("const string NAME = \"Flint\";\nvoid fn main() { println(\"{0}\", NAME); }");
    assert_eq!(out, "Flint\n");
}
