//! Tests of contracts (`req`, `ens`): how they are written, their names and types.
//! What is proven is tested in `prove.rs`; without a solver a program with them does not run.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_contracts_test_{}_{n}.fl", std::process::id()));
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

fn have_solver() -> bool {
    let runs = |s: &str| Command::new(s).arg("--version").output().is_ok();
    std::env::var("FLINT_SOLVER").map_or(runs("cvc5") || runs("z3"), |s| runs(&s))
}

#[track_caller]
fn output(src: &str, want: &str) {
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "{err}");
    assert_eq!(out, want);
}

/// `decls` has exactly one error, with `msg` in it.
#[track_caller]
fn error(decls: &str, msg: &str) {
    let (ok, _, err) = flint("check", &format!("{decls}\nvoid fn main() {{ }}\n"));
    assert!(!ok, "no error, expected: {msg}");
    assert!(err.contains(msg), "expected: {msg}\n{err}");
    assert!(err.contains("1 error(s) found"), "expected one error\n{err}");
}

const PROGRAM: &str = r#"
use std::heap::{List};

const i32 MAX = 10;
struct Point { i32 x; i32 y; }
impl Equatable for Point { bool fn equals(this, Point o) { return this.x == o.x; } }
struct Counter { i32 n; }
impl Counter {
    own Counter fn make(i32 n) @req n < MAX ens result.n == n@ { return Counter { n = n }; }
    i32 fn at(this, i32 k) @req k >= 0, this.n > k ens result >= 0@ { return this.n - k; }
    void fn add(mut this, i32 k) @req k > 0, this.n > 0 ens this.n >= k@ { this.n += k; }
}

i32 fn get(i32[] a, usize i)
    @req a.len > 0, i < a.len@
{
    return a[i];
}
T fn first<T>(T[] a) where T : Equatable @req a.len > 0@ { return a[0]; }
void fn emptyBody(i32 a, i32 n) @req a < n@ { }
void fn literal(Point p) @req p == (Point { x = 1, y = 2 })@ { }
void fn choice(i32 a, bool b, bool c) @req a > 0 ? b : c@ { }
i32 fn total() @req true@ { return 3; }
#[proof(trusted)] own String fn copyOf(string s) @req !s.isEmpty()@ { return s.toString(); }
#[proof(trusted)] void fn grow(mut List<i32> l, own String s) @req l.len() < 5, s.len() > 0 ens l.len() > 0@ { l.push(1); }
bool fn small(i32 x) { return x < 1000; }
const i32 fn square(i32 x) @req x < 100 ens result >= 0@ { return x * x; }

void fn main() {
    mut c := own Counter::make(2);
    c.add(1);
    println("{0} {1} {2} {3}", get([1, 2, 3], 1), c.at(1), first([4, 5]), total());
    mut List<i32> l = own List::new();
    grow(mut l, own copyOf("text"));
    const i32 Q = square(4);
    println("{0} {1}", l.len(), Q);
}
"#;

/// The program with its contracts (`@...@`), and with spaces in their place.
fn with_and_without() -> (String, String) {
    let mut without = String::new();
    for (i, part) in PROGRAM.split('@').enumerate() {
        if i % 2 == 0 {
            without.push_str(part);
        } else {
            without.push_str(&" ".repeat(part.len()));
        }
    }
    (PROGRAM.replace('@', ""), without)
}

#[test]
fn kept_contracts_change_nothing_when_run() {
    if !have_solver() {
        return;
    }
    let (with, without) = with_and_without();
    output(&with, "2 2 4 3\n1 16\n");
    output(&without, "2 2 4 3\n1 16\n");
}

#[test]
fn broken_req_stops_at_the_call() {
    if !have_solver() {
        return;
    }
    let src = "i32 fn get(i32[] a, usize i) req i < a.len { return a[i]; }\nvoid fn main() { println(\"{0}\", get([1, 2], 7)); }\n";
    let (ok, _, err) = flint("run --interp", src);
    assert!(!ok);
    assert!(err.contains("`get` needs `i < a.len`") && err.contains("get([1, 2], 7)"), "{err}");
}

#[test]
fn req_ens_and_result_are_ordinary_names() {
    if !have_solver() {
        return;
    }
    output(
        r#"
struct S { i32 req; i32 ens; }
i32 fn result(i32 req, i32 ens) { return req + ens; }
i32 fn twice(i32 req) req req > 0 { return req * 2; }
void fn main() {
    req := 5;
    mut ens := own S { req = 1, ens = 2 };
    ens.req = req;
    println("{0} {1}", result(ens.req, ens.ens), twice(req));
}
"#,
        "7 10\n",
    );
}

#[test]
fn conditions_must_be_bool() {
    error("void fn f(i32 x) req x { }", "expected `bool`, found `i32`");
    error("i32 fn f(i32 x) ens x > 0, result { return x; }", "expected `bool`, found `i32`");
    error("struct A { i32 n; }\nimpl A { i32 fn f(this) req this.n { return 1; } }", "expected `bool`, found `i32`");
}

#[test]
fn names_are_checked() {
    error("void fn f(i32 x) req y > 0 { }", "cannot find variable `y`");
    // Variables of the body are not visible.
    error("i32 fn f(i32 x) ens local > 0 { local := x; return local; }", "cannot find variable `local`");
}

#[test]
fn result_is_only_in_ens() {
    error("i32 fn f(i32 x) req result > 0 { return x; }", "`result` can only be used in `ens`");
    error("void fn f(i32 x) ens result > 0 { }", "the function returns nothing");
    error("i32 fn f(i32 result) ens result > 0 { return result; }", "a parameter has the same name");
}

#[test]
fn conditions_only_read() {
    error("void fn f(mut i32 x) req x++ > 0 { }", "cannot change a value");
    error("bool fn g(mut i32 x) { return true; }\nvoid fn f(mut i32 x) req g(mut x) { }", "cannot lend a value for changing");
    error("struct A { i32 n; }\nbool fn g(own A a) { return true; }\nvoid fn f(own A a) req g(own a) { }", "cannot give a value away");
    error("struct A { i32 n; }\nimpl A { bool fn inc(mut this) { this.n += 1; return true; } }\nvoid fn f(mut A a) req a.inc() { }", "`a` can only be read in a contract");
    error("Result<i32, string> fn f(string s) req try bool::parse(s) { return Ok(1); }", "cannot return from the function");
}

#[test]
fn form_of_contracts() {
    error("void fn f(i32 x) req { }", "`req` needs a condition");
    error("void fn f(i32 x) req x > 0 req x < 5 { }", "written only once");
    error("i32 fn f(i32 x) ens result > 0 req x > 0 { return x; }", "`req` is written before `ens`");
}

#[test]
fn not_on_traits() {
    error("trait T { void fn f(this, i32 x) req x > 0; }", "a method of a trait cannot have");
    error("trait T { void fn f(this, i32 x); }\nstruct A { i32 n; }\nimpl T for A { void fn f(this, i32 x) req x > 0 { } }", "a method of a trait cannot have");
}

#[test]
fn errors_of_body_and_contract_together() {
    let (ok, _, err) = flint("check", "i32 fn f(i32 x) req y > 0 { return z; }\nvoid fn main() { }\n");
    assert!(!ok);
    assert!(err.contains("`y`") && err.contains("`z`") && err.contains("2 error(s) found"), "{err}");
}
