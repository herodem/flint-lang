//! Tests of `Option<T>`, generic enums, methods and traits on enums, and default bodies of trait methods.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_option_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] })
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
    let (ok, out, err) = flint("run", src);
    assert!(ok, "program failed:\n{err}");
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
fn option_some_none_match_or() {
    let out = run_ok(
        r#"
Option<usize> fn find(i32[5] a, i32 x) {
    foreach (i in 0..<a.len) {
        if (a[i] == x) { return Some(i); }
    }
    return None;
}

void fn main() {
    i32[5] a = [4, 8, 15, 16, 23];
    println("{0}", find(a, 15));
    println("{0}", find(a, 99));
    match (find(a, 16)) {
        Some(i) => { println("{0}", "at " + i.toString()); }
        None => { println("missing"); }
    }
    println("{0}", find(a, 99).or(77));
    println("{0}", find(a, 4).isSome());
    println("{0}", find(a, 4).isNone());
    Option<i32> e = None;
    println("{0}", e == None);
    println("{0}", None == e);
    println("{0}", e != Some(3));
    mut Option<f64> m = None;
    m = Some(2.5);
    println("{0}", m);
    println("{0}", Option<u8>::None);
    Option<Option<i32>> nested = Some(None);
    println("{0}", nested);
}
"#,
    );
    assert_eq!(out, "Some(2)\nNone\nat 3\n77\ntrue\nfalse\ntrue\ntrue\ntrue\nSome(2.5)\nNone\nSome(None)\n");
}

#[test]
fn try_on_option_returns_none() {
    let out = run_ok(
        r#"
Option<i32> fn half(i32 x) {
    if (x % 2 == 0) { return Some(x / 2); }
    return None;
}

Option<i32> fn quarter(i32 x) {
    h := try half(x);
    q := try half(h);
    return Some(q);
}

void fn main() {
    println("{0}", quarter(12));
    println("{0}", quarter(6));
    println("{0}", quarter(7));
}
"#,
    );
    assert_eq!(out, "Some(3)\nNone\nNone\n");
}

#[test]
fn option_of_a_move_type_is_moved() {
    let out = run_ok(
        r#"
Option<string> fn lookup(string key) {
    if (key == "a") { return Some("alpha"); }
    return None;
}

struct User {
    string name;
    Option<string> email;
}

void fn show(User u) {
    match (u.email) {
        Some(e) => { println("{0}", u.name + " <" + e + ">"); }
        None => { println("{0}", u.name); }
    }
}

own Option<T> fn wrap<T>(own T x) {
    return Some(own x);
}

void fn main() {
    s := lookup("a");
    println("{0}", s);
    t := lookup("b");
    v := t.or("none");
    println("{0}", v);
    show(User { name = "Ana", email = Some("ana@example.com") });
    show(User { name = "Bob", email = None });
    w := wrap(v);
    println("{0}", w);
}
"#,
    );
    assert_eq!(out, "Some(alpha)\nnone\nAna <ana@example.com>\nBob\nSome(none)\n");
    check_err(
        r#"
own Option<String> fn n() { return Some(own String::from("a")); }
void fn main() { a := own n(); b := own a; println("{0}", a); }
"#,
        &["`a` was given away"],
    );
    check_err(
        r#"
own Option<String> fn n() { return Some(own String::from("a")); }
void fn main() { a := n(); }
"#,
        &["must be marked `own`"],
    );
}

#[test]
fn option_holds_a_pointer_instead_of_null() {
    let out = run_ok(
        r#"
void fn main() {
    mut u8[4] buf = [1, 2, 3, 4];
    Option<*mut u8> p = Some(&mut buf[1]);
    match (p) {
        Some(ptr) => { unsafe { *ptr = 9; } }
        None => {}
    }
    println("{0}", buf);
    Option<*const u8> q = None;
    println("{0}", q.isNone());
}
"#,
    );
    assert_eq!(out, "[1, 9, 3, 4]\ntrue\n");
}

#[test]
fn option_errors() {
    check_err("void fn main() { x := None; }", &["cannot tell what `T` is in this `Option`", "Option<i32> x = None;"]);
    check_err(
        "void fn main() { Option<i32> x = Some(1); match (x) { Some(v) => { println(\"{0}\", v); } } }",
        &["missing: `None`", "add `None => { ... }`"],
    );
    check_err(
        "i32 fn f() { Option<i32> x = None; v := try x; return v; } void fn main() {}",
        &["`try` passes `None` on to the caller, but this function returns `i32`"],
    );
    check_err(
        "Result<i32, string> fn f() { Option<i32> x = None; v := try x; return Ok(v); } void fn main() {}",
        &["needs a function that returns an `Option`"],
    );
    check_err("void fn main() { Option<i32> x = Some(1); println(\"{0}\", x.isOk()); }", &["`Option` has no method `isOk`", "not a `Result`"]);
    check_err("void fn main() { Option<i32> x = Some(1); i32 y = x; }", &["mismatched types"]);
    check_err("void fn main() { Option x = Some(1); }", &["`Option` needs its type arguments"]);
    check_err("enum Option { A } void fn main() {}", &["`Option` is a built-in type"]);
    check_err("impl<T> Option<T> { bool fn x(this) { return true; } } void fn main() {}", &["`Option` is built in and cannot get methods of its own", "impl<T> MyTrait for Option<T>"]);
    check_err("void fn main() { Some := 3; }", &["`Some` is a case of the built-in `Option`"]);
    check_err("void fn main() { y := Option<i32, i32>::None; }", &["`Option` takes 1 type argument(s), but 2 were given"]);
}

#[test]
fn generic_enums() {
    let out = run_ok(
        r#"
enum Tree<T> {
    Leaf(T),
    Pair(T, T),
    Node { T value, i32 depth },
    Empty,
}

own String fn describe<T>(Tree<T> t) where T : Printable {
    match (t) {
        Leaf(v) => { return "leaf " + v.toString(); }
        Pair(a, b) => { return string::format("pair {0} {1}", a, b); }
        Node { value, depth } => { return string::format("node {0} at {1}", value, depth); }
        Empty => { return String::from("empty"); }
    }
}

void fn main() {
    t := own Tree::Leaf(3);
    println("{0}", describe(t));
    Tree<string> p = own Tree::Pair("a", "b");
    println("{0}", describe(p));
    println("{0}", describe(Tree::Node { value = 2.5, depth = 1 }));
    println("{0}", describe(Tree<bool>::Empty));
    println("{0}", t);
    println("{0}", t == Tree::Leaf(3));
}
"#,
    );
    assert_eq!(out, "leaf 3\npair a b\nnode 2.5 at 1\nempty\nLeaf(3)\ntrue\n");
}

#[test]
fn generic_enum_errors() {
    check_err("enum Tree<T> { Leaf(T) } void fn main() { Tree<i32> x = own Tree::Leaf(\"a\"); }", &["expected `i32`, found `string`"]);
    check_err("enum Tree<T> { Leaf(T) } void fn main() { Tree x = own Tree::Leaf(1); }", &["`Tree` needs its type arguments"]);
    check_err("enum Tree<T> { Leaf(T), E } void fn main() { x := Tree::E; }", &["cannot tell what `T` is in this `Tree`"]);
    check_err(
        "enum Tree<T> where T : Comparable { Leaf(T) } struct P { i32 x; } void fn main() { t := Tree::Leaf(P { x = 1 }); }",
        &["`P` does not have the trait `Comparable`, which `T` of `Tree` needs"],
    );
    check_err("enum List<T> { Cons(T, List<T>), Nil } void fn main() {}", &["enum `List` contains itself"]);
    check_err("enum Wrap<T> { W(Wrap<Option<T>>), E } void fn main() {}", &["nests without end"]);
    check_err("enum E<i32 N> { X } void fn main() {}", &["an enum cannot have the number parameter `N`"]);
    check_err("copy enum P<T> { A(T) } void fn main() {}", &["which is not copy"]);
}

#[test]
fn methods_and_functions_of_enums() {
    let out = run_ok(
        r#"
enum Shape {
    Circle(f64),
    Rect { f64 w, f64 h },
}

impl Shape {
    f64 fn area(this) {
        match (this) {
            Circle(r) => { return 3.0 * r * r; }
            Rect { w, h } => { return w * h; }
        }
    }
    own Shape fn unit() {
        return Shape::Rect { w = 1.0, h = 1.0 };
    }
    void fn grow(mut this) {
        this = own Shape::Circle(10.0);
    }
}

enum Dir { Up, Down }

impl Dir {
    Dir fn flip(this) {
        match (this) {
            Up => { return Dir::Down; }
            Down => { return Dir::Up; }
        }
    }
    Dir fn start() { return Dir::Up; }
}

void fn main() {
    s := own Shape::Circle(1.0);
    println("{0}", s.area());
    mut u := own Shape::unit();
    println("{0}", u.area());
    u.grow();
    println("{0}", u);
    d := Dir::start();
    println("{0}", d.flip());
    f := Dir::start;
    println("{0}", f().flip().flip());
}
"#,
    );
    assert_eq!(out, "3\n1\nCircle(10)\nDown\nUp\n");
    check_err(
        "enum Shape { Circle(f64) } impl Shape { f64 fn Circle(this) { return 1.0; } } void fn main() {}",
        &["`Shape` already has a variant `Circle`"],
    );
    check_err(
        "enum Shape { Circle(f64) } impl Shape { f64 fn area(this) { return 1.0; } } void fn main() { x := Shape::area(); }",
        &["`area` takes `this`; call it on a value"],
    );
    check_err(
        "enum Shape { Circle(f64) } void fn main() { s := own Shape::Circle(1.0); println(\"{0}\", s.area()); }",
        &["`Shape` has no method `area`", "impl Shape"],
    );
    check_err(
        "enum Shape { Circle(f64) } void fn main() { s := own Shape::Circle(1.0); println(\"{0}\", s < s); }",
        &["operator `<` cannot be used with `Shape`", "impl Comparable for Shape"],
    );
}

#[test]
fn traits_on_enums() {
    let out = run_ok(
        r#"
enum Level { Low, Mid, High }

impl Comparable for Level {
    i32 fn compare(this, Level other) {
        return (i32)this - (i32)other;
    }
}

impl Printable for Level {
    void fn write(this, mut Writer out) {
        match (this) {
            Low => { out.write("low"); }
            Mid => { out.write("mid"); }
            High => { out.write("high"); }
        }
    }
}

enum Money { Cents(i64) }

impl Equatable for Money {
    bool fn equals(this, Money other) {
        return true;
    }
}

own T fn biggest<T>(own T a, own T b) where T : Comparable {
    if (a > b) { return a; }
    return b;
}

enum Pair<T> { Two(T, T), One(T) }

impl<T> Printable for Pair<T> where T : Printable {
    void fn write(this, mut Writer out) {
        match (this) {
            Two(a, b) => { out.format("<{0}|{1}>", a, b); }
            One(a) => { out.format("<{0}>", a); }
        }
    }
}

void fn main() {
    println("{0}", Level::Low < Level::High);
    println("{0}", Level::High <= Level::Mid);
    println("{0}", biggest(Level::Mid, Level::Low));
    println("{0}", Level::High);
    println("{0}", Some(Level::Mid));
    println("{0}", Money::Cents(1) == Money::Cents(2));
    println("{0}", Pair::Two(1, 2));
    println("{0}", Some(Pair::One("x")));
}
"#,
    );
    assert_eq!(out, "true\nfalse\nmid\nhigh\nSome(mid)\ntrue\n<1|2>\nSome(<x>)\n");
}

#[test]
fn default_bodies_of_trait_methods() {
    let out = run_ok(
        r#"
trait Describe {
    own String fn name(this);
    own String fn twice(this) {
        return this.name() + this.name();
    }
    own String fn loud(this) {
        return this.twice() + "!";
    }
    bool fn same(this, Self other) {
        return this.name() == other.name();
    }
}

enum Dir { Up, Down }

impl Describe for Dir {
    own String fn name(this) { return this.toString(); }
}

struct Dog { i32 age; }

impl Describe for Dog {
    own String fn name(this) { return String::from("dog"); }
    own String fn loud(this) { return String::from("WOOF"); }
}

void fn hello<T>(T x) where T : Describe {
    println("{0}", x.loud());
}

void fn main() {
    println("{0}", Dir::Up.twice());
    println("{0}", Dir::Down.loud());
    println("{0}", Dir::Up.same(Dir::Up));
    println("{0}", Dir::Up.same(Dir::Down));
    d := own Dog { age = 3 };
    println("{0}", d.twice());
    hello(d);
    hello(Dir::Up);
}
"#,
    );
    assert_eq!(out, "UpUp\nDownDown!\ntrue\nfalse\ndogdog\nWOOF\nUpUp!\n");
    check_err(
        "trait A { i32 fn a(this); i32 fn b(this) { return this.a() + 1; } } enum E { X } impl A for E { } void fn main() {}",
        &["`impl A for E` is missing the method `a`"],
    );
    // The method of the type and the default of the trait are both there, as in Rust.
    let out = run_ok("trait A { i32 fn b(this) { return 1; } } enum E { X } impl E { i32 fn b(this) { return 2; } } impl A for E { } void fn main() { println(\"{0} {1}\", E::X.b(), (E::X as A).b()); }");
    assert_eq!(out, "2 1\n");
    check_err("trait A { i32 fn b(this) { return \"x\"; } } void fn main() {}", &["expected `i32`, found `string`"]);
    check_err(
        "trait A { i32 fn b(this) { return this.c(); } } void fn main() {}",
        &["has no method `c`"],
    );
}

#[test]
fn option_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/options.fl")).unwrap();
    let out = run_ok(&src);
    assert!(out.contains("Some("), "unexpected output:\n{out}");
}
