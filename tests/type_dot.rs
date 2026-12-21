//! Tests of `::` for things of a type (`Point::origin()`, `Color::Red`,
//! `i32::parse`), the old `.` form (explained by an error) and the rule that
//! variables cannot be named like types.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_dot_test_{}_{n}.fl", std::process::id()));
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



const POINT: &str = "struct Point { i32 x; i32 y; }
impl Point {
    own Point fn origin() { return Point { x = 0, y = 0 }; }
    own Point fn at(i32 x, i32 y) { return Point { x = x, y = y }; }
    i32 fn sum(this) { return this.x + this.y; }
}
";

#[test]
fn struct_function_with_colons() {
    let src = format!("{POINT}void fn main() {{
    mut p := own Point::at(2, 3);
    println(\"{{0}}\", p.sum());
    println(\"{{0}}\", Point::origin().sum());
    p = own Point::origin();
    println(\"{{0}}\", p.x);
}}");
    assert_eq!(run_ok(&src), "5\n0\n0\n");
}

#[test]
fn struct_function_as_value() {
    let src = format!("{POINT}void fn main() {{
    f := Point::at;
    println(\"{{0}}\", f(4, 5).sum());
}}");
    assert_eq!(run_ok(&src), "9\n");
}

#[test]
fn generic_struct_function_with_colons() {
    let src = "struct Stack<T, i32 N> where T : Copy { T[N] items; i32 len; }
impl<T, i32 N> Stack<T, N> where T : Copy {
    own Stack<T, N> fn filled(T v) { return Stack<T, N> { items = [v; N], len = 0 }; }
}
struct Pair<A, B> { A a; B b; }
impl<A, B> Pair<A, B> {
    own Pair<A, B> fn make(own A a, own B b) { return Pair<A, B> { a = own a, b = own b }; }
}
void fn main() {
    s := own Stack<u8, 3>::filled(7);
    println(\"{0}\", s.items);
    p := own Pair::make(1, true);
    println(\"{0}\", p.b);
    q := own Pair<i32, string>::make(2, \"x\");
    println(\"{0}\", q.b);
}";
    assert_eq!(run_ok(src), "[7, 7, 7]\ntrue\nx\n");
}

#[test]
fn colons_everywhere_on_types() {
    let src = "enum Color { Red, Green, }
enum Shape { Circle(f64), Rect { f64 w, f64 h } }
usize fn variants<E>() where E : Enum { return E::count(); }
f64 fn area(Shape s) {
    match (s) {
        Shape::Circle(r) => { return 3.0 * r * r; }
        Shape::Rect { w, h } => { return w * h; }
    }
}
void fn main() {
    println(\"{0}\", Color::Green);
    println(\"{0}\", Color::count());
    println(\"{0}\", variants<Color>());
    println(\"{0}\", Color::fromIndex(0));
    println(\"{0}\", i32::parse(\"12\").or(0));
    println(\"{0}\", own string::format(\"{0}\", 3));
    println(\"{0}\", area(Shape::Rect { w = 2.0, h = 3.0 }));
    println(\"{0}\", area(Shape::Circle(1.0)));
    o := Option<i32>::Some(4);
    println(\"{0}\", o);
    c := Color::Red;
    println(\"{0}\", c.index());
}";
    assert_eq!(run_ok(src), "Green\n2\n2\nRed\n12\n3\n6\n3\nSome(4)\n0\n");
}

#[test]
fn old_dot_is_explained() {
    check_err(
        &format!("{POINT}void fn main() {{ p := own Point.origin(); }}"),
        &["Flint uses `::` for things of a type (`.` is for values)", "write `Point::origin(...)`"],
    );
    check_err(
        "struct S<T> { T v; }
impl<T> S<T> { own S<T> fn of(own T v) { return S<T> { v = own v }; } }
void fn main() { s := own S<i32>.of(1); }",
        &["Flint uses `::` for things of a type", "write `S<...>::of`"],
    );
    check_err(
        "enum Color { Red, Green }\nvoid fn main() { c := Color.Red; }",
        &["Flint uses `::` for things of a type", "write `Color::Red`"],
    );
    check_err(
        "enum Shape { Rect { f64 w, f64 h } }\nvoid fn main() { s := Shape.Rect { w = 1.0, h = 2.0 }; }",
        &["write `Shape::Rect { ... }`"],
    );
    check_err(
        "void fn main() { println(\"{0}\", i32.parse(\"1\").or(0)); }",
        &["write `i32::parse(...)`"],
    );
    check_err(
        "void fn main() { println(\"{0}\", own string.format(\"{0}\", 1)); }",
        &["write `string::format(...)`"],
    );
    check_err(
        "i32 fn n<E>() where E : Enum { return E.count(); }\nenum C { A }\nvoid fn main() { println(\"{0}\", n<C>()); }",
        &["write `E::count(...)`"],
    );
    check_err(
        "enum Color { Red, Green }
void fn main() {
    c := Color::Red;
    match (c) { Color.Red => { } _ => { } }
}",
        &["Flint uses `::` for things of a type", "write `::Red` in the pattern"],
    );
}

#[test]
fn colons_only_after_types() {
    check_err(
        &format!("{POINT}void fn main() {{ p := own Point::origin(); println(\"{{0}}\", p::sum()); }}"),
        &["`p` is a value, not a type", "for a value write `p.sum(...)`"],
    );
    check_err(
        &format!("{POINT}void fn main() {{ p := own Point::origin(); println(\"{{0}}\", p.x::y); }}"),
        &["`::` goes only after the name of a type or a module"],
    );
    check_err(
        "void fn main() { println(\"{0}\", Foo::bar()); }",
        &["`Foo` is not a type"],
    );
}

#[test]
fn variables_cannot_be_named_like_types() {
    check_err(
        &format!("{POINT}void fn main() {{ Point := 5; }}"),
        &["`Point` is the name of a struct and cannot be used as a variable name"],
    );
    check_err(
        &format!("{POINT}void fn f(i32 Point) {{ }}\nvoid fn main() {{ }}"),
        &["`Point` is the name of a struct"],
    );
    check_err(
        &format!("{POINT}i32 Point = 1;\nvoid fn main() {{ }}"),
        &["`Point` is the name of a struct"],
    );
    check_err(
        "trait Shape { f64 fn area(this); }\nvoid fn main() { Shape := 1; }",
        &["`Shape` is the name of a trait"],
    );
    check_err(
        "T fn id<T>(T a) { T := 5; return a; }\nvoid fn main() { println(\"{0}\", id(1)); }",
        &["`T` is the name of a type parameter"],
    );
    check_err(
        "struct P<T> { T a; }\nvoid fn main() { foreach (P in 0..2) { } }",
        &["`P` is the name of a struct"],
    );
    check_err(
        "type Id = i32;\nvoid fn main() { Id := 1; }",
        &["`Id` is the name of a type alias"],
    );
}

#[test]
fn functions_cannot_be_named_like_types() {
    check_err(
        &format!("{POINT}void fn Point() {{ }}\nvoid fn main() {{ }}"),
        &["`Point` is the name of a struct and cannot be used as a function name"],
    );
}
