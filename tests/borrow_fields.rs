//! Tests of fields and variant data that keep a borrow (`'a Player p;`, `'a mut Player p;`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_bfield_test_{}_{n}.fl", std::process::id()));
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
fn read_and_mut_borrow_fields() {
    let out = run_both(r#"struct Player { String name; i32 score; }
struct View { 'a Player p; }
struct Edit { 'a mut Player p; }
i32 fn score(View v) { return v.p.score; }
void fn main() {
    mut pl := own Player { name = own String::from("Ann"), score = 3 };
    v := own View { p = pl };
    println("{0}", score(v));
    println("{0}", v.p.name);
    mut e := own Edit { p = mut pl };
    e.p.score += 10;
    e.p.name.append("!");
    println("{0}", e.p.score);
    println("{0}", pl.score);
    println("{0}", pl.name);
}
"#);
    assert_eq!(out, "3\nAnn\n13\n13\nAnn!\n");
}

#[test]
fn methods_and_handing_out_the_borrow() {
    let out = run_both(r#"struct Player { String name; i32 score; }
struct Edit { 'a mut Player p; i32 step; }
impl Edit {
    void fn add(mut this) { this.p.score += this.step; }
    i32 fn score(this) { return this.p.score; }
    'a mut Player fn release(own this) { return this.p; }
}
struct Holder<T> { 'a mut T item; }
impl<T> Holder<T> {
    T fn get(this) { return this.item; }
}
void fn twice(mut Edit e) { e.add(); e.add(); }
void fn main() {
    mut pl := own Player { name = own String::from("Ann"), score = 3 };
    mut e := own Edit { p = mut pl, step = 2 };
    e.add();
    twice(mut e);
    println("{0}", e.score());
    q := mut e.release();
    q.score += 100;
    println("{0}", pl.score);
    mut n := own String::from("x");
    h := own Holder { item = mut n };
    println("{0}", h.get());
    w := h.get();
    println("{0}", w.len());
}
"#);
    assert_eq!(out, "9\n109\nx\n1\n");
}

#[test]
fn field_borrows_something_else() {
    let out = run_both(r#"struct Player { String name; i32 score; }
struct Edit { 'a mut Player p; }
void fn main() {
    mut a := own Player { name = own String::from("A"), score = 1 };
    mut b := own Player { name = own String::from("B"), score = 2 };
    mut e := own Edit { p = mut a };
    e.p.score += 10;
    e.p = mut b;
    e.p.score += 100;
    println("{0}", e.p.name);
    println("{0}", a.score);
    println("{0}", b.score);
}
"#);
    assert_eq!(out, "B\n11\n102\n");
}

#[test]
fn variant_data_keeps_a_borrow() {
    let out = run_both(r#"struct Player { String name; i32 score; }
enum Pick { Left('a mut Player), Right { 'a mut Player p, i32 bonus }, Nobody }
void fn give(mut Pick k) {
    match (k) {
        Pick::Left(p) => { p.score += 1; }
        Pick::Right { p, bonus } => { p.score += bonus; }
        Pick::Nobody => {}
    }
}
void fn main() {
    mut a := own Player { name = own String::from("A"), score = 1 };
    mut k := own Pick::Left(mut a);
    give(mut k);
    mut k2 := own Pick::Right { p = mut a, bonus = 5 };
    give(mut k2);
    println("{0}", a.score);
}
"#);
    assert_eq!(out, "7\n");
}

const HEAD: &str = "struct Player { String name; i32 score; }\nstruct View { 'a Player p; }\nstruct Edit { 'a mut Player p; }\n";

#[test]
fn borrow_field_errors() {
    let main = |body: &str| format!("{HEAD}void fn main() {{\n    mut pl := own Player {{ name = own String::from(\"Ann\"), score = 3 }};\n{body}\n}}\n");
    check_err(&main("    mut v := own View { p = pl };\n    v.p.score = 5;\n    println(\"{0}\", v.p.score);"), &["cannot change `v.p.score`: `v.p` is a read borrow"]);
    check_err(&main("    e := own Edit { p = mut pl };\n    println(\"{0}\", pl.score);\n    e.p.name.append(\"x\");"), &["cannot use `pl` because it is lent for changing", "cannot call `append` on `e.p.name` (it changes `this`)"]);
    check_err(&main("    e := own Edit { p = pl };"), &["field `p` keeps a borrow for changing, so the value must be lent with `mut`", "write `p = mut pl`"]);
    check_err(&main("    v := own View { p = pl };\n    pl.score = 9;\n    println(\"{0}\", v.p.score);"), &["cannot change `pl` because it is borrowed"]);
    check_err(&main("    v := own View { p = Player { name = own String::from(\"B\"), score = 1 } };\n    println(\"{0}\", v.p.score);"), &["field `p` keeps a borrow, but this is a new value"]);
    check_err(&main("    e := own Edit { p = mut pl };\n    f := own e.copy();"), &["a `Edit` cannot be copied: it keeps a borrow for changing"]);
    check_err(&main("    e := own Edit { p = mut pl };\n    f := own Edit { p = mut pl };\n    println(\"{0}\", e.p.score);"), &["cannot lend `pl` for changing because it is already lent for changing"]);
    // Like Rust: `&'a mut` cannot be handed out through `&mut self`.
    check_err(&format!("{HEAD}impl Edit {{ 'a mut Player fn grab(mut this) {{ return this.p; }} }}\nvoid fn main() {{ }}\n"), &["the result cannot borrow for `'a`", "take `own this`"]);
    // The borrow handed out by `own this` keeps `pl` lent.
    check_err(&main("    e := own Edit { p = mut pl };\n    q := mut e.release();\n    println(\"{0}\", pl.score);\n    q.score += 1;").replace("struct Edit { 'a mut Player p; }\n", "struct Edit { 'a mut Player p; }\nimpl Edit { 'a mut Player fn release(own this) { return this.p; } }\n"), &["cannot use `pl` because it is lent for changing"]);
    // Through a value lent for reading, a borrow for changing can only be read.
    check_err(&format!("{HEAD}enum Pick {{ Left('a mut Player) }}\nvoid fn give(Pick k) {{ match (k) {{ Pick::Left(p) => {{ p.score += 1; }} }} }}\nvoid fn main() {{ }}\n"), &["cannot change `p.score`"]);
    check_err(&format!("{HEAD}struct Bad {{ mut Player p; }}\nvoid fn main() {{ }}\n"), &["'a mut Player p;"]);
}
