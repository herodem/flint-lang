//! Tests of borrows of separate fields (`change(mut this.a, this.b)`), as in Rust.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_parts_test_{}_{n}.fl", std::process::id()));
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


const ITEMS: &str = r#"use std::heap::{Box, List};
use std::heap::String;
struct P { i32 x; i32 y; List<i32> l; }
impl P {
    i32 fn sum(this) { return this.x + this.y; }
    void fn add(mut this, i32 n) { this.x += n; }
    void fn take(mut this, mut i32 o) { this.x += o; o = 0; }
    mut i32 fn px(mut this) { return this.x; }
    List<i32> fn list(this) { return this.l; }
}
union U { i32 a; u32 b; }
struct H { Box<P> b; P p; P q; i32 z; (i32, i32) t; P[2] arr; }
void fn two(mut i32 a, mut i32 b) { t := a; a = b; b = t; }
void fn one(mut i32 a, i32 b) { a += b; }
own P fn mk(i32 x) { return P { x = x, y = x + 1, l = own List<i32>::of([x]) }; }
own H fn mh() { return H { b = own Box::new(own mk(1)), p = own mk(10), q = own mk(20), z = 5, t = (1, 2), arr = [own mk(30), own mk(40)] }; }
"#;

/// Accepted, and both back ends print `want`.
fn runs(items: &str, body: &str, want: &str) {
    assert_eq!(run_both(&format!("{ITEMS}{items}\nvoid fn main() {{ {body} }}\n")), want, "{body}");
}

fn wrong(body: &str, expected: &str) {
    check_err(&format!("{ITEMS}\nvoid fn main() {{ mut p := own mk(1); mut h := own mh(); {body} }}\n"), &[expected]);
}

#[test]
fn separate_fields_in_one_call() {
    let items = r#"impl H {
    void fn go(mut this) {
        one(mut this.p.x, this.p.y);
        two(mut this.p.x, mut this.q.x);
        this.p.add(this.q.sum());
        this.p.take(mut this.q.y);
        one(mut this.t.0, this.t.1);
        one(mut this.arr[0].x, this.arr[1].y);
        this.p.l.push(this.z);
    }
}"#;
    runs(items, r#"mut h := own mh(); h.go(); println("{0} {1} {2} {3} {4} {5} {6}", h.p.x, h.p.y, h.q.x, h.q.y, h.t.0, h.arr[0].x, h.p.l.len());"#, "83 11 21 0 3 71 2\n");
}

#[test]
fn separate_fields_kept() {
    let items = r#"enum St { Run(String), Stop }
struct G { List<i32> items; i32 count; St st; String name; P p; P q; }
impl G {
    void fn go(mut this) {
        foreach (mut x in this.items) { x += 1; this.count += x; }
        match (mut this.st) { Run(s) => { s.append("!"); this.count += 100; } Stop => {} }
        a := mut this.p;
        b := mut this.q;
        n := this.name;
        a.x += b.x;
        b.add(a.x);
        this.count += 1;
        println("{0} {1} {2} {3}", n, a.x, b.x, this.count);
    }
}"#;
    runs(
        items,
        r#"mut g := own G { items = own List<i32>::of([1, 2]), count = 0, st = St::Run(own String::from("r")), name = own String::from("g"), p = own mk(1), q = own mk(5) };
        g.go();
        r := &mut g.p; k := &g.q; r.x += k.y;
        l := mut g.items; nm := own g.name; l.push(1);
        println("{0} {1} {2}", g.p.x, nm, l.len());"#,
        "g 6 11 106\n12 g 3\n",
    );
}

/// Also for a `Box`: `h.b.x` goes through `Deref`, so all of `h.b` is lent.
#[test]
fn the_same_part_is_an_error() {
    wrong("two(mut p.x, mut p.x);", "cannot lend `p.x` for changing because it is already lent for changing");
    wrong("one(mut p.x, p.sum());", "cannot lend `p` because `p.x` is lent for changing");
    wrong("q := mut p; one(mut p.x, 1); q.x = 1;", "cannot lend `p` for changing because it is already lent for changing");
    wrong("q := &p.y; one(mut p.px(), *q); println(\"{0}\", *q);", "cannot lend `p` for changing because `p.y` is borrowed");
    wrong("q := &mut p.x; n := own p; *q = 1;", "cannot give away `p` because `p.x` is lent for changing");
    wrong("q := mut h.p; h.p.y = 3; q.x = 1;", "`h.p`");
    wrong("mut a := [1, 2]; two(mut a[0], mut a[1]);", "is already lent for changing");
    wrong("two(mut p.l[0], mut p.l[1]);", "cannot lend `p.l` for changing because it is already lent for changing");
    wrong("two(mut h.b.x, mut h.b.y);", "cannot lend `h.b` for changing because it is already lent for changing");
    wrong("mut u := own U { a = 1 }; q := &mut u.a; r := &mut u.b; *q = 1; *r = 2;", "cannot lend `u` for changing because it is already lent for changing");
}

/// A borrow that a method of a `mut` parameter gives is tied to the parameter.
#[test]
fn results_of_methods_lock_a_mut_parameter() {
    check_err(&format!("{ITEMS} void fn f(mut P p) {{ l := p.list(); p.l.push(1); println(\"{{0}}\", l[0]); }} void fn main() {{}}"), &["cannot lend `p` for changing because it is borrowed"]);
    check_err(&format!("{ITEMS} impl H {{ void fn f(mut this) {{ l := this.p.list(); this.p.l.push(1); println(\"{{0}}\", l[0]); }} }} void fn main() {{}}"), &["because `this.p` is borrowed"]);
    runs("impl H { void fn f(mut this) { l := this.p.list(); this.q.l.push(1); this.z += l[0]; } }", r#"mut h := own mh(); h.f(); println("{0}", h.z);"#, "15\n");
}
