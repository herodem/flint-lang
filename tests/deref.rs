//! Automatic dereference (traits `Deref` / `DerefMut`): `.field` and
//! `.method()` on a `Box` or another wrapper reach the value inside.

const TAG: &str = "deref";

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

const PLAYER: &str = r#"
use std::heap::Box;
copy struct Pos { i32 x; i32 y; }
struct Player { String name; i32 hp; Pos pos; i32[3] items; }
impl Player {
    void fn heal(mut this, i32 n) { this.hp += n; }
    i32 fn health(this) { return this.hp; }
}
own Player fn make(string name) {
    return Player { name = own String::from(name), hp = 10, pos = Pos { x = 1, y = 2 }, items = [1, 2, 3] };
}
"#;

#[test]
fn box_fields_and_methods_without_get() {
    let out = run_ok(&format!("{PLAYER}{}", r#"
void fn main() {
    mut b := own Box::new(own make("Jan"));
    println("{0}", b.hp);
    println("{0}", b.name);
    b.hp = 20;
    b.hp += 1;
    b.hp++;
    b.heal(5);
    println("{0}", b.health());
    b.pos.x = 7;
    println("{0}", b.pos.x + b.pos.y);
}
"#));
    assert_eq!(out, "10\nJan\n27\n9\n");
}

#[test]
fn borrows_loops_and_arguments_through_box() {
    let out = run_ok(&format!("{PLAYER}{}", r#"
void fn bump(mut i32 v) { v++; }
i32 fn hp(Player p) { return p.hp; }
void fn main() {
    mut b := own Box::new(own make("Eva"));
    bump(mut b.hp);
    n := b.name;
    println("{0}", n);
    foreach (mut i in b.items) { i = i * 10; }
    foreach (i in b.items) { println("{0}", i); }
    println("{0}", b.items.len);
    println("{0}", hp(b.get()));
}
"#));
    assert_eq!(out, "Eva\n10\n20\n30\n3\n11\n");
}

#[test]
fn box_in_box_and_copy_struct_inside() {
    let out = run_ok(r#"
use std::heap::Box;
copy struct Pos { i32 x; i32 y; }
void fn main() {
    mut bb := own Box::new(own Box::new(Pos { x = 5, y = 6 }));
    bb.x = 9;
    println("{0}", bb.x + bb.y);
    mut b := own Box::new(Pos { x = 1, y = 2 });
    v := mut b.getMut();
    v.x = 3;
    println("{0}", b.x);
}
"#);
    assert_eq!(out, "15\n3\n");
}

#[test]
fn own_deref_trait() {
    let out = run_ok(r#"
struct Inner { i32 n; }
impl Inner { i32 fn twice(this) { return this.n * 2; } }
struct Wrap { Inner inner; i32 reads; }
impl Deref for Wrap { type Target = Inner; Inner fn deref(this) { return this.inner; } }
impl DerefMut for Wrap { mut Inner fn derefMut(mut this) { return this.inner; } }
void fn main() {
    mut w := own Wrap { inner = Inner { n = 4 }, reads = 0 };
    println("{0}", w.twice());
    w.n = 5;
    println("{0}", w.n);
    println("{0}", w.reads);
}
"#);
    assert_eq!(out, "8\n5\n0\n");
}

#[test]
fn changes_need_deref_mut() {
    let err = check_err(r#"
struct P { i32 hp; }
impl P { void fn heal(mut this) { this.hp++; } }
struct Ro { P p; }
impl Deref for Ro { type Target = P; P fn deref(this) { return this.p; } }
void fn main() {
    mut r := own Ro { p = P { hp = 1 } };
    println("{0}", r.hp);
    r.hp = 5;
    r.heal();
}
"#);
    assert!(err.contains("`Ro` has `Deref` but not `DerefMut`"), "{err}");
    assert_eq!(err.matches("not `DerefMut`").count(), 2, "{err}");
}

#[test]
fn own_this_method_cannot_take_the_value_out() {
    let err = check_err(r#"
use std::heap::Box;
struct P { i32 hp; }
impl P { own P fn eat(own this) { return this; } }
void fn main() {
    b := own Box::new(own P { hp = 1 });
    x := own b.eat();
}
"#);
    assert!(err.contains("`eat` takes `own this`"), "{err}");
    assert!(err.contains("1 error(s) found"), "{err}");
}

#[test]
fn deref_impl_must_match() {
    let err = check_err(r#"
struct P { i32 hp; }
struct A { P p; }
impl Deref for A { type Target = P; own P fn deref(this) { return P { hp = 1 }; } }
struct B { P p; }
impl DerefMut for B { mut P fn derefMut(mut this) { return this.p; } }
void fn main() { }
"#);
    assert!(err.contains("method `deref` does not match trait `Deref`"), "{err}");
    assert!(err.contains("`B` has `DerefMut` but not `Deref`"), "{err}");
}

#[test]
fn own_fields_and_methods_win() {
    let out = run_ok(r#"
struct Inner { i32 n; }
impl Inner { i32 fn name(this) { return 1; } }
struct Wrap { Inner inner; i32 n; }
impl Wrap { i32 fn name(this) { return 2; } }
impl Deref for Wrap { type Target = Inner; Inner fn deref(this) { return this.inner; } }
void fn main() {
    w := own Wrap { inner = Inner { n = 10 }, n = 20 };
    println("{0}", w.n);
    println("{0}", w.name());
}
"#);
    assert_eq!(out, "20\n2\n");
}

// ----- `*b` on a wrapper with `Deref` (safe, unlike `*p` on a pointer) -----

#[test]
fn star_reads_and_writes_a_box() {
    let out = run_ok(r#"
use std::heap::{Box, String};
struct P { i32 x; }
void fn bump(mut Box<i32> b) {
    *b += 10;
}
void fn main() {
    mut b := own Box::new(5);
    *b = 6;
    *b += 1;
    (*b)++;
    x := *b;
    println("{0}", x);
    bump(mut b);
    println("{0}", *b);
    mut s := own Box::new(own String::from("ab"));
    v := *s;
    println("{0}", v);
    (*s).append("c");
    println("{0}", *s);
    println("{0}", (*s).len());
    mut bp := own Box::new(own P { x = 1 });
    (*bp).x = 9;
    println("{0}", (*bp).x);
    mut bb := own Box::new(own Box::new(3));
    **bb = 4;
    println("{0}", **bb);
    *bb = own Box::new(7);
    println("{0}", **bb);
}
"#);
    assert_eq!(out, "8\n18\nab\nabc\n3\n9\n4\n7\n");
}

#[test]
fn star_on_own_deref_type() {
    let out = run_ok(r#"
struct Inner { i32 n; }
struct Wrap { Inner inner; }
impl Deref for Wrap { type Target = Inner; Inner fn deref(this) { return this.inner; } }
impl DerefMut for Wrap { mut Inner fn derefMut(mut this) { return this.inner; } }
void fn main() {
    mut w := own Wrap { inner = Inner { n = 4 } };
    (*w).n = 5;
    println("{0}", (*w).n);
    *w = Inner { n = 6 };
    println("{0}", w.n);
}
"#);
    assert_eq!(out, "5\n6\n");
}

#[test]
fn star_write_needs_deref_mut_and_a_mut_variable() {
    let err = check_err(r#"
use std::heap::Box;
struct P { i32 hp; }
struct Ro { P p; }
impl Deref for Ro { type Target = P; P fn deref(this) { return this.p; } }
void fn main() {
    mut r := own Ro { p = P { hp = 1 } };
    println("{0}", (*r).hp);
    *r = P { hp = 2 };
    b := own Box::new(1);
    *b = 2;
}
"#);
    assert!(err.contains("`Ro` has `Deref` but not `DerefMut`"), "{err}");
    assert!(err.contains("cannot change `*b`"), "{err}");
}

#[test]
fn star_cannot_take_the_value_out() {
    let err = check_err(r#"
use std::heap::{Box, String};
void fn main() {
    b := own Box::new(own String::from("x"));
    mut String s = own *b;
    println("{0}", s);
}
"#);
    assert!(err.contains("cannot take the `String` out of its wrapper"), "{err}");
}

#[test]
fn star_on_a_pointer_still_needs_unsafe() {
    let err = check_err(r#"
void fn main() {
    mut x := 1;
    p := &raw mut x;
    *p = 2;
}
"#);
    assert!(err.contains("only allowed inside `unsafe"), "{err}");
}

// ----- `[ ]`, slices and `foreach` through `Deref` -----

#[test]
fn indexing_through_deref() {
    let out = run_ok(r#"
use std::sync::{LazyLock, Mutex};
use std::heap::{Box, List};
i32[4] fn squares() { return [0, 1, 4, 9]; }
static LazyLock<i32[4]> TABLE = own LazyLock::new(squares);
static Mutex<List<i32>> LOG = own Mutex::new(own List<i32>::new());
void fn main() {
    println("{0}", TABLE[3]);
    foreach (x in TABLE) { println("{0}", x); }
    s := TABLE[1..2];
    println("{0}", s[1]);
    println("{0}", TABLE.len);
    mut g := own LOG.lock().unwrap();
    g.push(5);
    g.push(6);
    g[0] = 50;
    g[1] += 1;
    println("{0}", g[0]);
    println("{0}", g[1]);
    foreach (mut v in g) { v++; }
    println("{0}", g[$]);
    mut b := own Box::new([1, 2, 3]);
    b[2] = 30;
    b[0]++;
    println("{0}", b[0] + b[2]);
}
"#);
    assert_eq!(out, "9\n0\n1\n4\n9\n4\n4\n50\n7\n8\n32\n");
}

#[test]
fn index_writes_need_deref_mut() {
    let err = check_err(r#"
struct Ro { i32[3] v; }
impl Deref for Ro { type Target = i32[3]; i32[3] fn deref(this) { return this.v; } }
void fn main() {
    mut r := own Ro { v = [1, 2, 3] };
    println("{0}", r[0]);
    r[1] = 5;
}
"#);
    assert!(err.contains("`Ro` has `Deref` but not `DerefMut`"), "{err}");
}

// ----- deref coercion -----------------------------------------------------

#[test]
fn deref_coercion_lends_the_target() {
    let out = run_ok(
        r#"
use std::heap::Box;
use std::heapless;
struct Player { String name; i32 hp; }
void fn heal(mut Player p) { p.hp += 5; }
void fn show(Player p) { println("{0} {1}", p.name, p.hp); }
void fn greet(string name) { println("Hello, {0}!", name); }
string fn nameOf(Player p) { return p.name; }
void fn main() {
    s := own String::from("Jan");
    greet(s);
    string t = s;
    println("{0}", t);
    greet(own String::from("temp"));
    p := own Player { name = own String::from("Ada"), hp = 3 };
    println("{0}", nameOf(p));
    mut string u = "x";
    u = p.name;
    println("{0}", u);
    mut b := own Box::new(own Player { name = own String::from("Bo"), hp = 1 });
    heal(mut b);
    show(b);
    println("{0}", nameOf(b));
    bs := own Box::new(own String::from("Eva"));
    greet(bs);
    mut heapless::String<16> h = own heapless::String::new();
    h.append("Zoe");
    greet(h);
}
"#,
    );
    assert_eq!(out, "Hello, Jan!\nJan\nHello, temp!\nAda\nAda\nBo 6\nBo\nHello, Eva!\nHello, Zoe!\n");
}

#[test]
fn deref_coercion_follows_the_borrow_rules() {
    let err = check_err("string fn bad() { s := own String::from(\"x\"); return s; }\nvoid fn main() { println(\"{0}\", bad()); }\n");
    assert!(err.contains("cannot return text borrowed from the local variable `s`"), "{err}");
    let err = check_err("void fn main() { mut s := own String::from(\"x\"); string t = s; s.append(\"y\"); println(\"{0}\", t); }\n");
    assert!(err.contains("cannot lend `s` for changing because it is borrowed"), "{err}");
    let err = check_err("void fn main() { n := 1; string s = own n.toString(); }\n");
    assert!(err.contains("expected `string`, found `String`"), "{err}");
}

#[test]
fn own_type_gets_deref_coercion_too() {
    let out = run_ok(
        r#"
struct Name { String text; }
impl Deref for Name {
    type Target = string;
    string fn deref(this) { return this.text; }
}
void fn greet(string name) { println("Hello, {0}!", name); }
void fn main() {
    n := own Name { text = own String::from("Ida") };
    greet(n);
}
"#,
    );
    assert_eq!(out, "Hello, Ida!\n");
}

/// A borrow of a new value (Rust: "returns a value referencing data owned by
/// the current function") is an error, not text that is already gone.
#[test]
fn borrow_of_a_new_value_cannot_be_kept() {
    let err = check_err("struct Player { string name; }\nstring fn createName() { return String::from(\"Ales\"); }\nvoid fn main() { mut p := own Player { name = \"Petr\" }; p.name = createName(); println(\"{0}\", p.name); }\n");
    assert!(err.contains("a borrow of a new value cannot be returned"), "{err}");
    let err = check_err("own String fn make() { return String::from(\"M\"); }\nvoid fn main() { string a = make(); println(\"{0}\", a); }\n");
    assert!(err.contains("a borrow of a new value cannot be kept"), "{err}");
    // lent to a parameter for the call, it is fine
    let out = run_ok("own String fn make() { return String::from(\"M\"); }\nvoid fn show(string s) { println(\"{0}\", s); }\nvoid fn main() { show(make()); }\n");
    assert_eq!(out, "M\n");
}
