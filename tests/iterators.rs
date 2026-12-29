//! Tests of `Iterator` and `foreach` over iterators, trait impls for slices (`impl T for u8[]`), generic methods and `AsRef`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_iter_test_{}_{n}.fl", std::process::id()));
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

#[test]
fn foreach_over_own_iterator() {
    let out = run_both(
        r#"
struct Countdown { i32 n; }

impl Iterator for Countdown {
    type Item = i32;
    Option<i32> fn next(mut this) {
        if (this.n == 0) { return None; }
        this.n -= 1;
        return Some(this.n + 1);
    }
}

void fn main() {
    foreach (x in own Countdown { n = 3 }) { println("{0}", x); }
    mut c := own Countdown { n = 5 };
    foreach (x in mut c) {
        if (x == 3) { break; }
        println("{0}", x);
    }
    println("{0}", c.next());
}
"#,
    );
    assert_eq!(out, "3\n2\n1\n5\n4\nSome(2)\n");
}

#[test]
fn iterable_gives_iterator() {
    let out = run_both(
        r#"
use std::heap::{List, String};

struct Words { List<String> items; }
struct WordIter { usize i; usize n; }

impl Iterator for WordIter {
    type Item = usize;
    Option<usize> fn next(mut this) {
        if (this.i >= this.n) { return None; }
        this.i += 1;
        return Some(this.i - 1);
    }
}

impl Iterable for Words {
    type Iter = WordIter;
    own WordIter fn iter(this) { return WordIter { i = 0, n = this.items.len() }; }
}

void fn main() {
    mut w := own Words { items = own List<String>::new() };
    w.items.push(own String::from("a"));
    w.items.push(own String::from("b"));
    foreach (i in w) { println("{0}", i); }
}
"#,
    );
    assert_eq!(out, "0\n1\n");
}

#[test]
fn foreach_mut_over_iterator_is_an_error() {
    check_err(
        r#"
struct C { i32 n; }
impl Iterator for C {
    type Item = i32;
    Option<i32> fn next(mut this) { return None; }
}
void fn main() { foreach (mut x in own C { n = 1 }) { } }
"#,
        &["`mut`"],
    );
}

#[test]
fn trait_for_slices() {
    let out = run_both(
        r#"
trait Total { i64 fn total(this); }

impl Total for i32[] {
    i64 fn total(this) {
        mut i64 s = 0;
        foreach (x in this) { s += (i64)x; }
        return s;
    }
}

void fn main() {
    i32[4] a = [1, 2, 3, 4];
    println("{0}", a[0..$].total());
    println("{0}", a[1..2].total());
}
"#,
    );
    assert_eq!(out, "10\n5\n");
}

#[test]
fn orphan_rule_for_slices() {
    check_err(
        r#"
impl Printable for i32[] {
    void fn write(this, mut Writer out) { }
}
void fn main() { }
"#,
        &["orphan rule"],
    );
}

#[test]
fn generic_methods() {
    let out = run_both(
        r#"
struct Box2 { i32 v; }

impl Box2 {
    &'a T fn pick<T>(this, &'a T a, &'a T b) where T : Comparable {
        return this.v > 0 ? a : b;
    }
    own Box2 fn make<T>(T x) where T : Printable {
        println("{0}", x);
        return Box2 { v = 1 };
    }
}

void fn main() {
    b := own Box2::make("hi");
    println("{0}", b.pick(&3, &4));
    println("{0}", b.pick(&"x", &"y"));
}
"#,
    );
    assert_eq!(out, "hi\n3\nx\n");
}

#[test]
fn as_ref_takes_many_kinds() {
    let out = run_both(
        r#"
use std::heap::{List, String};

usize fn size<C>(C data) where C : AsRef<u8[]> { return data.asRef().len; }

void fn main() {
    s := own String::from("abcd");
    mut l := own List<u8>::new();
    l.push(1);
    u8[3] a = [1, 2, 3];
    println("{0}", size("xyz"));
    println("{0}", size(s));
    println("{0}", size(l));
    println("{0}", size(a[0..$]));
    println("{0}", size(a));
}
"#,
    );
    assert_eq!(out, "3\n4\n1\n3\n3\n");
}

#[test]
fn utf8_from_bytes() {
    let out = run_both(
        r#"
use std::heap::String;

void fn main() {
    u8[3] ok = [104, 105, 33];
    u8[3] bad = [104, 255, 33];
    match (String::fromUtf8(ok[0..$])) { Ok(s) => { println("{0}", s); } Err(e) => { println("{0}", e); } }
    match (String::fromUtf8(bad[0..$])) { Ok(s) => { println("{0}", s); } Err(e) => { println("{0}", e.validUpTo()); } }
}
"#,
    );
    assert_eq!(out, "hi!\n1\n");
}

#[test]
fn trait_for_every_array() {
    let out = run_both(
        r#"
trait Describe { own String fn describe(this); }

impl<T, usize N> Describe for T[N] where T : Printable {
    own String fn describe(this) {
        return string::format("{0} items, first {1}", N, this[0]);
    }
}

void fn main() {
    i32[3] a = [7, 8, 9];
    println("{0}", a.describe());
    bool[2] b = [true, false];
    println("{0}", b.describe());
    println("{0}", a.asRef().len);
}
"#,
    );
    assert_eq!(out, "3 items, first 7\n2 items, first true\n3\n");
}

#[test]
fn array_impl_needs_every_length() {
    check_err(
        r#"
trait X { usize fn n(this); }
impl<T> X for T[N] { usize fn n(this) { return 0; } }
void fn main() { }
"#,
        &["impl<T, usize N> Trait for T[N]"],
    );
}

#[test]
fn trait_methods_take_own_type_parameters() {
    let out = run_both(
        r#"trait Sink { void fn put(mut this, u64 v); u64 fn total(this); }
struct Sum { u64 t; }
impl Sink for Sum {
    void fn put(mut this, u64 v) { this.t += v; }
    u64 fn total(this) { return this.t; }
}
trait Feed { void fn feed<S>(this, mut S s) where S : Sink; }
struct P { u64 x; u64 y; }
impl Feed for P {
    void fn feed<S>(this, mut S s) where S : Sink { s.put(this.x); s.put(this.y); }
}
impl Feed for u64 {
    void fn feed<S>(this, mut S s) where S : Sink { s.put(this); }
}
u64 fn sumOf<T>(T v) where T : Feed {
    mut s := own Sum { t = 0 };
    v.feed(mut s);
    return s.total();
}
void fn main() {
    p := own P { x = 3, y = 4 };
    mut s := own Sum { t = 0 };
    p.feed(mut s);
    println("{0}", s.total());
    println("{0}", sumOf(p));
    println("{0}", sumOf((u64)10));
}
"#,
    );
    assert_eq!(out, "7\n7\n10\n");
    check_err(
        r#"trait Sink { void fn put(mut this, u64 v); }
trait Feed { void fn feed<S>(this, mut S s) where S : Sink; }
struct P { u64 x; }
impl Feed for P {
    void fn feed(this, u64 s) { }
}
void fn main() { }
"#,
        &["must have the same type parameters"],
    );
}
