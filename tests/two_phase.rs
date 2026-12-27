//! Tests of two-phase borrows: the arguments of a `mut this` method may read the receiver.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_two_phase_test_{}_{n}.fl", std::process::id()));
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

const DECLS: &str = r#"use std::heap::{List, Box};
struct V { i32 n; List<i32> l; i32[4] a; }
impl V {
    own V fn make() { return V { n = 1, l = own List<i32>::new(), a = [4, 3, 2, 1] }; }
    i32 fn get(this) { return this.n; }
    void fn add(mut this, i32 x) { this.n += x; }
    void fn join(mut this, V o) { this.n += o.n; }
    i32 fn inc(mut this) { this.n += 1; return this.n; }
    void fn keep(mut this, &i32 r) { this.n += *r; }
    void fn both(mut this, i32 x, i32 y) { this.n = this.n * 100 + x * 10 + y; }
    void fn self2(mut this) { this.add(this.get()); this.l.push(this.n); }
    void fn call<F>(mut this, own F f) where F : i32 Fn() { this.n += f(); }
}
trait Grow { void fn grow(mut this, i32 x); i32 fn size(this); }
impl Grow for V { void fn grow(mut this, i32 x) { this.n += x; } i32 fn size(this) { return this.n; } }
void fn growT<T>(mut T t) where T : Grow { t.grow(t.size()); }
void fn param(mut V v) { v.add(v.get()); }
void fn paramRef(&mut V v) { v.add(v.get()); v.l.push((i32)v.l.len()); }
void fn free(mut V v, i32 x) { v.n += x; }
struct W { V v; }
impl Deref for W { type Target = V; V fn deref(this) { return this.v; } }
impl DerefMut for W { mut V fn derefMut(mut this) { return this.v; } }
copy struct C { i32 n; }
impl C { void fn add(mut this, i32 x) { this.n += x; } i32 fn get(this) { return this.n; } }
"#;

#[test]
fn arguments_may_read_the_receiver() {
    let list = [
        (r#"mut l := own List<usize>::new(); l.push(l.len()); l.push(l.len()); l.push(l[0] + l[1] + 5); println("{0} {1} {2}", l[0], l[1], l[2]);"#, "0 1 6"),
        (r#"mut v := own V::make(); v.add(v.get() + v.n); println("{0}", v.n);"#, "3"),
        (r#"mut v := own V::make(); v.l.push(v.n); v.l.push(v.l[0] + v.get()); println("{0} {1}", v.l[0], v.l[1]);"#, "1 2"),
        (r#"mut v := own V::make(); v.add(v.get() + V::make().get()); v.self2(); println("{0} {1}", v.n, v.l[0]);"#, "6 6"),
        (r#"mut v := own V::make(); v.both(v.get(), v.n + 1); println("{0}", v.n);"#, "112"),
        (r#"mut v := own V::make(); param(mut v); paramRef(&mut v); growT(mut v); println("{0} {1}", v.n, v.l[0]);"#, "8 0"),
        (r#"mut v := own V::make(); { q := mut v; q.add(q.get()); } { r := &mut v; r.add(r.get()); } println("{0}", v.n);"#, "4"),
        (r#"mut c := C { n = 2 }; c.add(c.get()); c.add(c.n); println("{0}", c.n);"#, "8"),
        (r#"mut a := [C { n = 1 }, C { n = 2 }]; a[0].add(a[1].get()); a[1].add(a[1].n + (i32)a.len); println("{0} {1}", a[0].n, a[1].n);"#, "3 6"),
        (r#"mut a := [1, 2, 3]; a.swap(0, a.len - 1); println("{0}", a[0]);"#, "3"),
        (r#"mut s := own String::from("ab"); s.append(own s.len().toString()); println("{0}", s);"#, "ab2"),
        (r#"mut s := own String::from("ab"); s.append(own s.copy()); println("{0}", s);"#, "abab"),
        (r#"mut s := own String::from("ab"); mut l := own List<string>::new(); l.push(s); l.push(l[0]); println("{0}", l[1]);"#, "ab"),
        (r#"mut a := [C { n = 1 }, C { n = 2 }]; { s := mut a[0..$]; s[1].add((i32)s.len); s.swap(0, s.len - 1); } println("{0}", a[0].n);"#, "4"),
        (r#"mut l := own List<i32>::new(); l.push(3); l.push(1); l[0] += l[1]; println("{0}", l[0]);"#, "4"),
        (r#"mut v := own V::make(); v.l.push(5); v.l.push((i32)v.l.len() + v.l[0]); println("{0}", v.l[1]);"#, "6"),
        (r#"use0 := 1; mut v := own V::make(); if (use0 == 1) { v.add(v.a[0] + v.a[v.a.len - 1]); } println("{0}", v.n);"#, "6"),
    ];
    // One program, so that it is compiled only once.
    let body: String = list.iter().map(|(b, _)| format!("    {{ {b} }}\n")).collect();
    let expected: String = list.iter().map(|(_, e)| format!("{e}\n")).collect();
    assert_eq!(run_both(&format!("{DECLS}void fn main() {{\n{body}}}\n")), expected);
}

#[test]
fn a_kept_borrow_or_a_change_is_an_error() {
    for (body, expected) in [
        (r#"mut s := own String::from("ab"); s.append(s);"#, "cannot lend `s` because it is lent for changing"),
        (r#"mut s := own String::from("ab"); s.append(s.trim());"#, "lent for changing"),
        (r#"mut v := own V::make(); v.join(v);"#, "cannot lend `v` because it is lent for changing"),
        (r#"mut v := own V::make(); v.keep(&v.n);"#, "lent for changing"),
        (r#"mut v := own V::make(); v.call(i32 fn() => v.get());"#, "lent for changing"),
        (r#"mut v := own V::make(); v.add(v.inc());"#, "cannot lend `v` for changing because it is borrowed"),
        (r#"mut v := own V::make(); free(mut v, v.get());"#, "lent for changing"),
        (r#"mut w := own W { v = own V::make() }; w.add(w.get());"#, "lent for changing"),
        (r#"mut w := own Box::new(own V::make()); w.add(w.get());"#, "lent for changing"),
        (r#"mut w := own List<V>::new(); w.push(own V::make()); w[0].add((i32)w.len());"#, "lent for changing"),
        (r#"mut l := own List<i32>::new(); l.push(1); l.swap(0, l.len() - 1);"#, "lent for changing"),
    ] {
        check_err(&format!("{DECLS}void fn main() {{\n{body}\n}}\n"), &[expected]);
    }
}
