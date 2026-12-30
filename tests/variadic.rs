//! Variadic functions: `void fn log<Args...>(Args... args)`, `foreach` over a pack, `args.len`, `args...`.


const TAG: &str = "variadic";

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

#[test]
fn values_of_any_types() {
    let out = run_ok(r#"
void fn log<Args...>(Args... args) where Args : Printable {
    print("{0}", args.len);
    print(":");
    foreach (a in args) {
        print(" ");
        print("{0}", a);
    }
    println("");
}
void fn main() {
    x := 5;
    log("x =", x, 2.5, true, 'c');
    log();
}
"#);
    assert_eq!(out, "5: x = 5 2.5 true c\n0:\n");
}

#[test]
fn fixed_parameters_structs_heap_and_passing_on() {
    let out = run_ok(r#"
use std::heap::String;
struct P { i32 x; i32 y; }
impl Printable for P {
    void fn write(this, mut Writer out) { out.format("({0}, {1})", this.x, this.y); }
}
void fn nth<Args...>(usize k, Args... args) where Args : Printable {
    mut usize i = 0;
    foreach (a in args) {
        if (i == k) { println("{0}", a); return; }
        i++;
    }
    println("none");
}
void fn both<Args...>(string head, Args... args) where Args : Printable {
    print("{0}", head);
    nth(0, args...);
    nth(args.len - 1, args...);
}
T fn pick<T, Args...>(T first, Args... rest) where T : Copy where Args : Printable {
    foreach (r in rest) { print("{0}", r); }
    println("");
    return first;
}
void fn main() {
    s := own String::from("heap");
    p := own P { x = 1, y = 2 };
    nth(1, 10, s, p);
    nth(2, 10, s, p);
    nth(5, 10);
    both("> ", 1, s, p);
    println("{0}", pick((u8)7, "x", s));
    println("{0}", s);
}
"#);
    assert_eq!(out, "heap\n(1, 2)\nnone\n> 1\n(1, 2)\nxheap\n7\nheap\n");
}

#[test]
fn break_continue_and_changing_the_values() {
    let out = run_ok(r#"
void fn some<Args...>(Args... args) where Args : Printable {
    mut usize i = 0;
    foreach (a in args) {
        i++;
        if (i == 1) { continue; }
        print("{0}", a);
        if (i >= 3) { break; }
    }
    println("");
}
void fn reset<Args...>(mut Args... args) where Args : Default {
    foreach (mut a in args) { a = own Args::default(); }
}
void fn twice<Args...>(mut Args... args) where Args : Default {
    reset(mut args...);
}
void fn main() {
    some('a', "b", 3, 4);
    mut a := 5;
    mut b := true;
    twice(mut a, mut b);
    println("{0} {1}", a, b);
}
"#);
    assert_eq!(out, "b3\n0 false\n");
}

#[test]
fn variadic_errors() {
    let err = check_err(r#"
struct P { i32 x; }
void fn log<Args...>(Args... args) where Args : Printable {
    x := args;
    foreach (mut b in args) { }
    print("{0}", args.foo);
}
void fn bad<Args...>(Args... args, i32 y) { }
void fn bad2(i32... xs) { }
void fn bad3<Args...>(Args first) { }
void fn bad4<Args...>(own Args... args) { }
void fn main() {
    log(1, P { x = 1 });
}
"#);
    assert!(err.contains("`args` holds any number of values of different types"), "{err}");
    assert!(err.contains("`foreach (mut ...)` changes the values, but `args` only reads them"), "{err}");
    assert!(err.contains("a pack has only `.len`, not `.foo`"), "{err}");
    assert!(err.contains("must be the last parameter"), "{err}");
    assert!(err.contains("`i32...` takes any number of values only with a pack of types"), "{err}");
    assert!(err.contains("the pack `Args...` needs a parameter that takes the values"), "{err}");
    assert!(err.contains("`own` packs are not supported yet"), "{err}");
    assert!(err.contains("`P` does not have the trait `Printable`, which `Args` of `log` needs"), "{err}");
}

#[test]
fn const_blocks_run_when_compiling_for_every_call() {
    let src = r#"
const usize fn holes(string s) {
    mut usize n = 0;
    mut usize i = 0;
    unsafe {
        while (i < textLen(s)) {
            if (textByte(s, i) == b'{') { n++; }
            i++;
        }
    }
    return n;
}
void fn say<Args...>(const string fmt, Args... args) where Args : Printable {
    const { if (holes(fmt) != args.len) { panic("the text has another number of {} than values"); } }
    print("{0}", fmt);
    foreach (a in args) { print(" "); print("{0}", a); }
    println("");
}
void fn outer<Args...>(const string fmt, Args... args) where Args : Printable {
    say(fmt, args...);
}
const string TWO = "{} {}";
void fn main() {
    say("{} {}", 1, 2);
    outer(TWO, 'a', true);
    say("none");
    LAST
}
"#;
    let out = run_ok(&src.replace("LAST", ""));
    assert_eq!(out, "{} {} 1 2\n{} {} a true\nnone\n");
    let err = check_err(&src.replace("LAST", "outer(\"{}\", 1, 2);"));
    assert!(err.contains("a check of `say` that runs when compiling fails: the text has another number of {} than values"), "{err}");
    assert!(err.contains("in this call"), "{err}");
    assert!(err.contains("the check fails here"), "{err}");
}

#[test]
fn const_parameter_errors() {
    let err = check_err(r#"
struct Pt { i32 x; }
const i32 fn same(i32 n) { return n; }
void fn show(const i32 n) { }
void fn bad(const i32 m, i32 r) {
    const { same(r); }
    const { return; }
}
void fn bad2(const mut i32 x, const Pt p) { }
void fn main() {
    mut k := 1;
    show(k);
    show(3);
}
"#);
    assert!(err.contains("`show` needs this value when the program is compiled, but it is known only when the program runs"), "{err}");
    assert!(err.contains("`r` is a value of the running program, so a `const { }` block cannot use it"), "{err}");
    assert!(err.contains("a `const { }` block cannot `return`"), "{err}");
    assert!(err.contains("a `const` parameter is a value known when compiling, so it cannot be `mut`, `own` or a pack"), "{err}");
    assert!(err.contains("a `const` parameter cannot have the type `Pt`"), "{err}");
}

/// Variadic methods (instance and static), also in a user's own trait implemented for a built-in type.
#[test]
fn variadic_methods_and_static_trait_fns_on_builtins() {
    let out = run_ok(r#"
struct Log { i32 count; }
impl Log {
    void fn add<Args...>(mut this, Args... args) where Args : Printable {
        foreach (a in args) {
            this.count += 1;
            print("[{0}]", a);
        }
        println("");
    }
    usize fn total<Args...>(Args... args) {
        return args.len;
    }
}
trait Hello {
    void fn hello<Args...>(Args... args) where Args : Printable;
}
impl Hello for i32 {
    void fn hello<Args...>(Args... args) where Args : Printable {
        foreach (a in args) { print("{0};", a); }
        println("");
    }
}
void fn main() {
    mut l := own Log { count = 0 };
    l.add(1, "a", 2.5);
    l.add();
    println("{0} {1}", l.count, Log::total(1, 2, 3, 4));
    i32::hello(7, "x");
    println("{0}", i32::default());
}
"#);
    assert_eq!(out, "[1][a][2.5]\n\n3 4\n7;x;\n0\n");
}

/// `string::format` and `out.format` come from the std traits `Format` and `WriteFormat`.
#[test]
fn format_and_out_format_through_traits() {
    let out = run_ok(r#"
struct Point { i32 x; i32 y; }
impl Printable for Point {
    void fn write(this, mut Writer out) {
        out.format("({0}, {1})", this.x, this.y);
    }
}
void fn main() {
    p := own Point { x = 3, y = 4 };
    s := own string::format("{0} has {1:X} and {2,5}|", p, 255, "ab");
    println("{0}", s);
    println("{0}", string::format("{0}", p));
    println("{0:F2}|{1,-4}|", 3.14159, 7);
}
"#);
    assert_eq!(out, "(3, 4) has FF and    ab|\n(3, 4)\n3.14|7   |\n");
}

/// A field of a temporary can be passed as a read-only argument (also to a pack).
#[test]
fn field_of_a_temporary_as_an_argument() {
    let out = run_ok(r#"
struct P { String name; }
impl Drop for P { void fn drop(mut this) { println("drop {0}", this.name); } }
own P fn make(string n) { return P { name = own String::from(n) }; }
void fn show(string s) { println("show {0}", s); }
void fn main() {
    show(make("a").name);
    println("{0}", make("b").name);
}
"#);
    assert_eq!(out, "show a\ndrop a\nb\ndrop b\n");
}

/// `try` of a struct or an `Option` as a value of `...`.
#[test]
fn try_as_an_argument() {
    let out = run_ok(
        r#"
copy struct D { i32 x; }
impl Printable for D { void fn write(this, mut Writer out) { out.format("D{0}", this.x); } }
Result<D, string> fn one() { return Ok(D { x = 1 }); }
Result<Option<D>, string> fn maybe() { return Ok(Some(D { x = 2 })); }
Result<void, string> fn all() {
    println("{0} {1}", try one(), try maybe());
    return Ok();
}
void fn main() { all().unwrap(); }
"#,
    );
    assert_eq!(out, "D1 Some(D2)\n");
}

#[test]
fn format_for_every_type_that_writes_text() {
    // Like Rust's `core::fmt::Write`: who says how to send text gets `format`.
    let out = run_ok(r#"
use std::fmt;
struct Upper { usize pieces; usize room; }
impl fmt::Write for Upper {
    Result<void, fmt::Error> fn writeText(mut this, string text) {
        if (this.room == 0) { return Err(fmt::Error { }); }
        this.room--;
        this.pieces++;
        print("{0}", text.toAsciiUppercase());
        return Ok();
    }
}
Result<void, fmt::Error> fn hello<W>(mut W out, string name) where W : fmt::Write {
    try out.format("hello {0,-5}|{1:X}\n", name, 255);
    return out.writeText("bye\n");
}
void fn main() {
    mut up := own Upper { pieces = 0, room = 100 };
    hello(mut up, "eva").unwrap();
    up.format("{0} {1}\n", (1, 'x'), 2.5).unwrap();
    println("{0}", up.pieces > 2);
    up.room = 0;
    println("{0} {1}", up.format("{0}", 1).isErr(), hello(mut up, "x").isErr());
}
"#);
    assert_eq!(out, "HELLO EVA  |FF\nBYE\n(1, X) 2.5\ntrue\ntrue true\n");
}

#[test]
fn format_of_a_trait_is_checked_at_compile_time() {
    let err = check_err(r#"
use std::fmt;
struct Out { }
impl fmt::Write for Out { Result<void, fmt::Error> fn writeText(mut this, string text) { return Ok(); } }
void fn g<W>(mut W o) where W : fmt::Write { o.format("{1}", 5).unwrap(); }
void fn main() {
    mut o := own Out { };
    o.format("a", 1).unwrap();
    g(mut o);
}
"#);
    assert!(err.contains("2 error(s) found") && err.contains(":5:") && err.contains(":8:"), "{err}");
}

#[test]
fn variadic_default_method_of_a_trait() {
    let out = run_ok(r#"
trait Log {
    void fn line(mut this, string text);
    void fn all<Args...>(mut this, const string mark, Args... args) where Args : Printable {
        foreach (a in args) { this.line(string::format("{0}{1}", mark, a)); }
    }
}
struct Con { i32 n; }
impl Log for Con { void fn line(mut this, string text) { this.n++; println("{0}: {1}", this.n, text); } }
void fn twice<L>(mut L log) where L : Log { log.all("- ", 1, "two"); log.all("+ "); }
void fn main() {
    mut c := own Con { n = 0 };
    c.all("* ", 2.5, true);
    twice(mut c);
}
"#);
    assert_eq!(out, "1: * 2.5\n2: * true\n3: - 1\n4: - two\n");
}
