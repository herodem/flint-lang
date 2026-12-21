//! Tests of `format`, `print`, `println` and `write` (C#-style composite formatting in std::fmt).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_format_test_{}_{n}.fl", std::process::id()));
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

fn run_err(src: &str, expected: &str) {
    let (ok, _, err) = flint("run", src);
    assert!(!ok, "program succeeded, expected a runtime error");
    assert!(err.contains(expected), "expected `{expected}` in:\n{err}");
}

fn fmt(call: &str) -> String {
    run_ok(&format!("void fn main() {{ println(\"{{0}}\", {call}); }}")).trim_end().to_string()
}

#[test]
fn indexes_reused_and_any_order() {
    let out = run_ok(
        r#"
void fn main() {
    name := "Eva";
    age := 21;
    s := own string::format("{0} is {1}; {1} is the age of {0}", name, age);
    println("{0}", s);
    println("{0}", string::format("{1}{0}", "a", "b"));
    println("{0}", string::format("no holes"));
}
"#,
    );
    assert_eq!(out, "Eva is 21; 21 is the age of Eva\nba\nno holes\n");
}

#[test]
fn braces_escaped() {
    assert_eq!(fmt(r#"string::format("{{x}} = {0}", 5)"#), "{x} = 5");
    assert_eq!(fmt(r#"string::format("}}{{")"#), "}{");
}

#[test]
fn alignment() {
    assert_eq!(fmt(r#"string::format("[{0,6}][{0,-6}][{1,2}]", "ab", "long")"#), "[    ab][ab    ][long]");
    assert_eq!(fmt(r#"string::format("[{0, 5:F1}]", 2.25)"#), "[  2.3]");
}

#[test]
fn integer_formats() {
    assert_eq!(fmt(r#"string::format("{0:D5}|{1:d3}|{0}", 42, -7)"#), "00042|-007|42");
    assert_eq!(fmt(r#"string::format("{0:X}|{0:x}|{0:X4}", 255)"#), "FF|ff|00FF");
    assert_eq!(fmt(r#"string::format("{0:N0}|{0:N}|{1:F1}", 1234567, 3)"#), "1,234,567|1,234,567.00|3.0");
    assert_eq!(fmt(r#"string::format("{0:P0}|{0:E2}", 5)"#), "500 %|5.00E+000");
}

#[test]
fn negative_hex_uses_type_width() {
    let out = run_ok(
        r#"
void fn main() {
    i8 a = -1;
    i32 b = -1;
    i64 c = -2;
    println("{0}", string::format("{0:X} {1:X} {2:x}", a, b, c));
}
"#,
    );
    assert_eq!(out, "FF FFFFFFFF fffffffffffffffe\n");
}

#[test]
fn float_formats() {
    assert_eq!(fmt(r#"string::format("{0:F2}|{0:F0}|{0}", 3.14159)"#), "3.14|3|3.14159");
    assert_eq!(fmt(r#"string::format("{0:F2}|{1:F2}", 0.125, -0.001)"#), "0.13|0.00");
    assert_eq!(fmt(r#"string::format("{0:N2}", -1234567.891)"#), "-1,234,567.89");
    assert_eq!(fmt(r#"string::format("{0:E}|{0:e2}", 1234.5678)"#), "1.234568E+003|1.23e+003");
    assert_eq!(fmt(r#"string::format("{0:P1}", 0.256)"#), "25.6 %");
    assert_eq!(fmt(r#"string::format("{0:F3}", 1.0 / 0.0)"#), "Infinity");
}

#[test]
fn other_values_are_printed_like_print() {
    let out = run_ok(
        r#"
enum Shape { Circle(f64), Dot }
void fn main() {
    a := [1, 2, 3];
    println("{0}", string::format("{0}|{1}|{2}|{3}|{4,6}|", true, Shape::Circle(2.5), a, a[1..2], Shape::Dot));
}
"#,
    );
    assert_eq!(out, "true|Circle(2.5)|[1, 2, 3]|[2, 3]|   Dot|\n");
}

#[test]
fn result_must_be_marked_own() {
    check_err(
        r#"void fn main() { s := string::format("{0}", 1); println("{0}", s); }"#,
        &["gives a new value", "own string::format(...)"],
    );
}

#[test]
fn works_with_consts() {
    let out = run_ok(
        r#"
const i32 MAX = 100;
void fn main() { println("{0}", string::format("max {0,5}", MAX)); }
"#,
    );
    assert_eq!(out, "max   100\n");
}

#[test]
fn arguments_are_only_read() {
    let out = run_ok(
        r#"
struct P { string name; }
void fn main() {
    p := own P { name = "Jan" };
    s := own string::format("{0}!", p.name);
    println("{0}", p.name + " " + s);
}
"#,
    );
    assert_eq!(out, "Jan Jan!\n");
}

#[test]
fn literal_errors_at_compile_time() {
    check_err(r#"void fn main() { println("{0}", string::format("{0} {2}", 1, 2)); }"#, &["uses `{2}`", "only 2 values"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0}")); }"#, &["uses `{0}`", "no values"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0}", 1, 2)); }"#, &["never used", "no `{1}`"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0", 1)); }"#, &["no closing `}`", "{{"]);
    check_err(r#"void fn main() { println("{0}", string::format("a } b")); }"#, &["no opening `{`", "}}"]);
    check_err(r#"void fn main() { println("{0}", string::format("{x}", 1)); }"#, &["needs the number of an argument"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0,x}", 1)); }"#, &["width after `,`"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0:Q}", 1)); }"#, &["unknown format `Q`"]);
    check_err(r#"void fn main() { println("{0}", string::format("{0:G3}", 1)); }"#, &["`G` takes no number"]);
}

/// A format that does not fit the type of the value is found while running
/// (the check of the text when compiling does not know the types).
#[test]
fn specifier_must_fit_the_type() {
    run_err(r#"void fn main() { println("{0}", string::format("{0:D2}", 1.5)); }"#, "only on whole numbers");
    run_err(r#"void fn main() { println("{0}", string::format("{0:F2}", "x")); }"#, "only on numbers");
    run_err(r#"void fn main() { println("{0}", string::format("{0:X}", true)); }"#, "only on numbers");
}

#[test]
fn bad_arguments() {
    check_err(
        r#"struct P { i32 x; }
void fn main() { p := own P { x = 1 }; println("{0}", string::format("{0}", p)); }"#,
        &["`P` does not have the trait `Printable`"],
    );
    check_err(r#"void fn main() { println("{0}", string::format("{0}", i32::parse("1"))); }"#, &["`Result<i32, string>` does not have the trait `Printable`"]);
    check_err(r#"void fn main() { println("{0}", string::format(5)); }"#, &["takes a format text first"]);
    check_err(r#"void fn main() { println("{0}", string::format()); }"#, &["needs a format text"]);
    check_err(r#"void fn main() { println("{0}", string::trim("x")); }"#, &["no function `trim`", "string::format(text, args...)"]);
}

/// The format text must be known when compiling (like Rust's `format!`): a
/// literal, a `const` or a `const` parameter.
#[test]
fn text_must_be_known_when_compiling() {
    check_err(
        r#"void fn main() { f := "{0} {1}"; println("{0}", string::format(f, 1)); }"#,
        &["takes a format text first", "known only when the program runs"],
    );
    let out = run_ok(
        r#"
const string F = "{0}-{1}";
void fn show(const string f, i32 x) { println(f, x); }
void fn main() {
    const string G = "{1:F1}/{0}";
    println("{0}", string::format(F, 1, 2));
    println("{0}", string::format(G, 1, 2.0));
    show("<{0}>", 7);
}
"#,
    );
    assert_eq!(out, "1-2\n2.0/1\n<7>\n");
    check_err(
        r#"void fn show(const string f, i32 x) { println(f, x); }
void fn main() { show("{1}", 7); }"#,
        &["uses `{1}`"],
    );
}

/// `print` writes without a line end, `println` with one (like Rust's `print!` / `println!`);
/// `println()` alone ends the line. The same in the interpreter and natively.
#[test]
fn print_and_println() {
    let src = r#"
void fn main() {
    print("a");
    print("{0}", 1);
    println("");
    println("b {0}", 2);
    print("{0}-", 3);
    x := own String::from("s");
    print("{0}", x);
    println("{0}", x);
    print("end");
}
"#;
    assert_eq!(run_ok(src), "a1\nb 2\n3-ss\nend");
    let (ok, native, err) = flint("run", src);
    if !err.contains("clang") {
        assert!(ok, "{err}");
        assert_eq!(native, "a1\nb 2\n3-ss\nend");
    }
    check_err("void fn main() { println(); }", &["`println` needs a format text", "`println(\"\")`"]);
    check_err("void fn main() { x := 1; print(x); }", &["takes a format text first", "print(\"{0}\", value)"]);
}
