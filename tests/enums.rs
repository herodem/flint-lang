//! Tests of enums: simple (C#-like) and with data (Rust-like), `match`, casts, `from`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_enum_test_{}_{n}.fl", std::process::id()));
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
fn simple_enum_prints_compares_and_copies() {
    let out = run_ok(
        r#"
enum Color { Red, Green, Blue }

Color fn next(Color c) {
    match (c) {
        Color::Red => { return Color::Green; }
        Color::Green => { return Color::Blue; }
        Color::Blue => { return Color::Red; }
    }
}

void fn main() {
    c := Color::Green;
    d := c;
    println("{0}", d);
    println("{0}", c == Color::Green);
    println("{0}", c != d);
    println("{0}", next(Color::Blue));
    println("{0}", c.toString() + "!");
    Color[3] all = [Color::Red, Color::Green, Color::Blue];
    foreach (x in all) {
        println("{0}", (i32)x);
    }
}
"#,
    );
    assert_eq!(out, "Green\ntrue\nfalse\nRed\nGreen!\n0\n1\n2\n");
}

#[test]
fn values_type_and_default() {
    let out = run_ok(
        r#"
enum Status : u8 {
    Ok = 1,
    Warning = 2,
    Error = 255,
    Unknown = 0,
} = Unknown;

enum Level { Low = 10, Mid, High }

void fn main() {
    println("{0}", (u8)Status::Error);
    println("{0}", (i32)Level::Mid);
    println("{0}", (Status)2);
    u8 n = 7;
    println("{0}", (Status)n);
    i64 big = 255;
    println("{0}", (Status)big);
    println("{0}", (u8)(Status)n);
}
"#,
    );
    assert_eq!(out, "255\n11\nWarning\nUnknown\nError\n0\n");
}

#[test]
fn from_gives_a_result() {
    let out = run_ok(
        r#"
enum Color { Red, Green, Blue }

void fn main() {
    match (Color::from(2)) {
        Ok(c) => { println("{0}", c); }
        Err(e) => { println("{0}", e); }
    }
    r := Color::from(5);
    match (r) {
        Ok(c) => { println("{0}", c); }
        Err(e) => { println("{0}", e); }
    }
    println("{0}", Color::from(1).or(Color::Red));
}
"#,
    );
    assert_eq!(out, "Blue\nthe number is not a value of Color\nGreen\n");
}

#[test]
fn variants_with_data_and_match() {
    let out = run_ok(
        r#"
enum Shape {
    Circle(f64),
    Point(f64, f64),
    Rect { f64 w, f64 h },
    Empty,
}

f64 fn area(Shape s) {
    match (s) {
        Shape::Circle(r) => { return 3.0 * r * r; }
        Shape::Rect { w, h } => { return w * h; }
        _ => { return 0.0; }
    }
}

void fn main() {
    Shape[4] shapes = own [Shape::Circle(1.0), Shape::Point(1.5, 2.0), Shape::Rect { w = 2.0, h = 3.0 }, Shape::Empty];
    foreach (s in shapes) {
        println("{0}", s);
        println("{0}", area(s));
    }
    match (shapes[1]) {
        Shape::Point(x, _) => { println("{0}", x); }
        Shape::Empty => { println("empty"); }
        Shape::Circle => { println("a circle, radius not needed"); }
        Shape::Rect { h } => { println("{0}", h); }
    }
    println("{0}", Shape::Circle(2.0) == Shape::Circle(2.0));
    println("{0}", Shape::Circle(2.0) == Shape::Empty);
}
"#,
    );
    assert_eq!(
        out,
        "Circle(1)\n3\nPoint(1.5, 2)\n0\nRect { w = 2, h = 3 }\n6\nEmpty\n0\n1.5\ntrue\nfalse\n"
    );
}

#[test]
fn short_patterns_without_enum_name() {
    let out = run_ok(
        r#"
enum Shape { Circle(f64), Empty }

void fn main() {
    s := own Shape::Circle(4.0);
    match (s) {
        Circle(r) => { println("{0}", r); }
        Empty => { println("empty"); }
    }
}
"#,
    );
    assert_eq!(out, "4\n");
}

#[test]
fn enum_with_move_data_is_borrowed_by_match() {
    let out = run_ok(
        r#"
enum Message { Text(String), Quit }

own Message fn make(string s) {
    return Message::Text(own String::from(s));
}

void fn show(Message m) {
    match (m) {
        Message::Text(t) => { println("{0}", "text: " + t); }
        Message::Quit => { println("quit"); }
    }
}

void fn main() {
    m := own Message::Text(own String::from("hello"));
    show(m);
    show(m);
    match (m) {
        Message::Text(t) => { println("{0}", t); }
        _ => { }
    }
    q := own make("new");
    show(q);
    match (make("tmp")) {
        Message::Text(t) => { println("{0}", t + "!"); }
        _ => { }
    }
    moved := own m;
    show(moved);
}
"#,
    );
    assert_eq!(out, "text: hello\ntext: hello\nhello\ntext: new\ntmp!\ntext: hello\n");
}

#[test]
fn enums_inside_structs_and_copy_enum() {
    let out = run_ok(
        r#"
enum Kind { Small, Big }
copy enum Pos { At(i32, i32), Nowhere }

copy struct Item {
    Kind kind;
    Pos pos;
}

void fn main() {
    a := Item { kind = Kind::Big, pos = Pos::At(1, 2) };
    b := a;
    println("{0}", b.kind);
    println("{0}", b.pos);
    p := Pos::At(3, 4);
    q := p;
    match (q) {
        Pos::At(x, y) => { println("{0}", x + y); }
        Pos::Nowhere => { }
    }
    println("{0}", p == q);
}
"#,
    );
    assert_eq!(out, "Big\nAt(1, 2)\n7\ntrue\n");
}

#[test]
fn match_must_handle_every_variant() {
    check_err(
        r#"
enum Color { Red, Green, Blue }
void fn main() {
    c := Color::Red;
    match (c) {
        Color::Red => { }
    }
}
"#,
        &["must handle every variant of `Color`, missing: `Green`, `Blue`", "`_ => { ... }`"],
    );
}

#[test]
fn match_pattern_errors() {
    check_err(
        r#"
enum Shape { Circle(f64), Rect { f64 w, f64 h } }
void fn main() {
    s := own Shape::Circle(1.0);
    match (s) {
        Shape::Circle { r } => { }
        Shape::Rect(a, b) => { }
        Shape::Square => { }
        _ => { }
        Shape::Circle(r) => { }
    }
    match (s) {
        Shape::Rect { w, z } => { }
        Color::Red => { }
        _ => { }
    }
}
"#,
        &[
            "`Circle` carries values in `( )`, not named fields",
            "`Rect` has named fields, write them in `{ }`",
            "enum `Shape` has no variant `Square`",
            "this case is never reached",
            "variant `Rect` has no field `z`",
            "this `match` is on `Shape`, not on `Color`",
        ],
    );
}

#[test]
fn creating_variants_wrongly() {
    check_err(
        r#"
enum Shape { Circle(f64), Rect { f64 w, f64 h }, Empty }
void fn main() {
    a := Shape::Circle;
    b := own Shape::Empty(1);
    c := own Shape::Circle(1.0, 2.0);
    d := own Shape::Rect { w = 1.0 };
    e := Shape::Triangle;
    f := own Shape::Circle("x");
}
"#,
        &[
            "`Shape::Circle` needs its data in `( )`",
            "`Shape::Circle(0.0)`",
            "`Shape::Empty` carries no data",
            "`Shape::Circle` carries 1 value(s), but 2 were given",
            "missing field(s) `h` in `Shape::Rect`",
            "enum `Shape` has no variant `Triangle`",
            "mismatched types",
        ],
    );
}

#[test]
fn cast_needs_a_default() {
    check_err(
        r#"
enum Color { Red, Green }
void fn main() {
    i32 n = 1;
    c := (Color)n;
}
"#,
        &["`(Color)n` needs a default variant", "enum Color { ... } = Red;", "Color::from(n)"],
    );
}

#[test]
fn cast_of_unknown_number_is_an_error() {
    check_err(
        r#"
enum Status : u8 { Ok = 1, Error = 255, Unknown = 0 } = Unknown;
void fn main() {
    s := (Status)7;
}
"#,
        &["7 is not the number of any variant of `Status`", "Ok = 1, Error = 255, Unknown = 0"],
    );
}

#[test]
fn casts_of_enums_with_data_are_errors() {
    check_err(
        r#"
enum Shape { Circle(f64), Empty }
void fn main() {
    s := Shape::Empty;
    n := (i32)s;
    i32 k = 1;
    t := (Shape)k;
    r := Shape::from(1);
}
"#,
        &[
            "cannot cast `Shape` to `i32`: its variants carry data",
            "cannot cast `i32` to `Shape`: its variants carry data",
            "`Shape::from` does not exist",
        ],
    );
}

#[test]
fn enum_cast_only_to_integers() {
    check_err(
        r#"
enum Color { Red, Green }
void fn main() {
    f := (f64)Color::Red;
    f64 x = 1.0;
    c := (Color)x;
}
"#,
        &["an enum can be cast only to an integer type", "only an integer can become an enum"],
    );
}

#[test]
fn declaration_errors() {
    check_err(
        r#"
enum A { X, Y = 0 }
enum B : f32 { X }
enum C : u8 { X = 300 }
enum D { X(D) }
copy enum E { X, Y }
copy enum F { X(String) }
enum G { X(i32) } = X;
enum H { X, Y } = Z;
enum I { X(i32) = 1 }
enum J { X, X }
void fn main() { }
"#,
        &[
            "variants `X` and `Y` have the same number 0",
            "must be an integer type, not `f32`",
            "the number 300 of `X` does not fit into `u8`",
            "enum `D` contains itself",
            "`copy` is not needed: enum `E` carries no data",
            "`X` has type `String`, which is not copy",
            "enum `G` carries data, so it cannot have a default",
            "enum `H` has no variant `Z`",
            "enum `I` carries data, so its variants cannot have numbers",
            "variant `X` is declared twice",
        ],
    );
}

#[test]
fn enum_name_is_not_a_variable_and_has_no_fields() {
    check_err(
        r#"
enum Color { Red, Green }
void fn main() {
    Color := 1;
    c := Color::Red;
    println("{0}", c.value);
}
"#,
        &[
            "`Color` is the name of an enum and cannot be used as a variable name",
            "enum `Color` has no fields",
            "compare it with `==`",
        ],
    );
}

#[test]
fn borrowed_data_keeps_the_enum_borrowed() {
    check_err(
        r#"
enum Message { Text(String), Quit }
void fn main() {
    mut m := own Message::Text(own String::from("a"));
    match (m) {
        Message::Text(t) => {
            m = Message::Quit;
            println("{0}", t);
        }
        _ => { }
    }
}
"#,
        &["cannot change `m` because it is borrowed"],
    );
}

#[test]
fn enum_with_data_is_not_copied_implicitly() {
    check_err(
        r#"
enum Message { Text(string), Quit }
void fn take(own Message m) { }
void fn main() {
    m := own Message::Text("a");
    take(m);
}
"#,
        &["takes ownership of this argument", "write `own m`"],
    );
}

#[test]
fn enums_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/enums.fl")).unwrap();
    let (ok, _, err) = flint("run", &src);
    assert!(ok, "examples/enums.fl failed:\n{err}");
}

/// An enum without variants has no values (Rust's `Infallible`, which
/// `std::core` has): `Result<T, Infallible>` is always `Ok`, and `match` on
/// such a value needs no arms.
#[test]
fn enum_without_variants() {
    let out = run_ok(
        r#"
enum Never { }
Result<i32, Never> fn f() { return Ok(5); }
Result<void, Infallible> fn g() { return Ok(); }
void fn main() {
    match (f()) { Ok(v) => { println("{0}", v); } Err(e) => { match (e) { } } }
    println("{0}", g().isOk());
}
"#,
    );
    assert_eq!(out, "5\ntrue\n");
    check_err("enum E : u8 { }\nvoid fn main() { }\n", &["enum `E` has no variants, so it has no numbers or default"]);
}
