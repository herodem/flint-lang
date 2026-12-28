//! Tests of C#-style casts `(T)x`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_cast_test_{}_{n}.fl", std::process::id()));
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
fn int_to_float_and_back() {
    let out = run_ok(
        r#"
void fn main() {
    x := 7;
    f := 2.9;
    println("{0}", (f64)x / 2.0);
    println("{0}", (i32)f);
    println("{0}", (i32)-2.9);
    println("{0}", (f32)x);
}
"#,
    );
    assert_eq!(out, "3.5\n2\n-2\n7\n");
}

#[test]
fn cast_binds_tighter_than_binary_operators() {
    // `(f64)a / b` casts only `a`; like in C#.
    let out = run_ok(
        r#"
void fn main() {
    a := 7;
    b := 2.0;
    println("{0}", (f64)a / b);
    n := 7;
    m := 2;
    println("{0}", (f64)(n / m));
    println("{0}", (f64)n / (f64)m);
}
"#,
    );
    assert_eq!(out, "3.5\n3\n3.5\n");
}

#[test]
fn cast_with_unary_and_fields() {
    let out = run_ok(
        r#"
copy struct P { i32 x; }
void fn main() {
    p := P { x = 5 };
    println("{0}", (f64)p.x * 1.5);
    println("{0}", (i64)-p.x);
    println("{0}", -(i64)p.x);
    println("{0}", (u8)(i32)-1);
}
"#,
    );
    assert_eq!(out, "7.5\n-5\n-5\n255\n");
}

#[test]
fn int_to_int_wraps() {
    let out = run_ok(
        r#"
void fn main() {
    big := 300;
    println("{0}", (u8)big);
    neg := -1;
    println("{0}", (u32)neg);
    u := (u8)200;
    println("{0}", (i8)u);
    x := 2147483647;
    println("{0}", (i64)x + 1);
}
"#,
    );
    assert_eq!(out, "44\n4294967295\n-56\n2147483648\n");
}

#[test]
fn float_to_int_saturates() {
    let out = run_ok(
        r#"
void fn main() {
    huge := 100000000000000000000.0;
    println("{0}", (i32)huge);
    println("{0}", (i32)-huge);
    println("{0}", (u8)-3.5);
    println("{0}", (u8)1000.0);
    zero := 0.0;
    println("{0}", (i32)(zero / zero));
}
"#,
    );
    assert_eq!(out, "2147483647\n-2147483648\n0\n255\n0\n");
}

#[test]
fn literals_take_the_target_type() {
    let out = run_ok(
        r#"
void fn main() {
    println("{0}", (i64)5000000000);
    f := (f32)0.5;
    g := f * 2.0;
    println("{0}", g);
    println("{0}", (u8)true);
    println("{0}", (i32)false);
}
"#,
    );
    assert_eq!(out, "5000000000\n1\n1\n0\n");
}

#[test]
fn literal_out_of_range_for_cast_is_an_error() {
    check_err(
        "void fn main() { println(\"{0}\", (u8)300); }",
        &["literal `300` does not fit into `u8`"],
    );
}

#[test]
fn parentheses_and_tuples_still_work() {
    let out = run_ok(
        r#"
void fn main() {
    a := 2;
    b := (a) * (a + 1);
    println("{0}", b);
    t := (a, 3);
    println("{0}", t.1);
    f := i32 fn(i32 x) => x * 2;
    println("{0}", (f)(4));
}
"#,
    );
    assert_eq!(out, "6\n3\n8\n");
}

#[test]
fn cast_result_in_typed_variable() {
    let out = run_ok(
        r#"
f64 fn avg(i32 total, i32 count) {
    return (f64)total / (f64)count;
}
void fn main() {
    println("{0}", avg(7, 2));
    i64 big = (i64)avg(9, 2);
    println("{0}", big);
}
"#,
    );
    assert_eq!(out, "3.5\n4\n");
}

#[test]
fn string_cast_is_an_error_with_help() {
    check_err(
        r#"void fn main() { s := "5"; x := (i32)s; }"#,
        &["cannot cast `string` to `i32`", "i32::parse(text)"],
    );
    check_err(
        "void fn main() { x := 5; s := (string)x; }",
        &["cannot cast to `string`", "x.toString()"],
    );
}

#[test]
fn number_to_bool_is_an_error() {
    check_err(
        "void fn main() { x := 5; b := (bool)x; }",
        &["cannot cast `i32` to `bool`", "x != 0"],
    );
    check_err(
        "void fn main() { b := true; f := (f64)b; }",
        &["cannot cast `bool` to `f64`"],
    );
}

#[test]
fn struct_cast_is_an_error() {
    check_err(
        r#"
copy struct P { i32 x; }
void fn main() { p := P { x = 1 }; n := (i32)p; }
"#,
        &["cannot cast `P` to `i32`", "only between number types"],
    );
}

#[test]
fn type_names_cannot_name_variables_or_functions() {
    check_err(
        "void fn main() { i32 := 5; }",
        &["`i32` is a built-in type and cannot be used as a variable name"],
    );
    check_err(
        "i32 fn f32() { return 1; } void fn main() { }",
        &["`f32` is a built-in type and cannot be used as a function name"],
    );
}

#[test]
fn mixed_number_error_suggests_cast() {
    check_err(
        "void fn main() { x := 7; f := 2.5; y := x * f; }",
        &["cannot apply `*` to `i32` and `f64`", "cast"],
    );
    check_err(
        "void fn main() { f := 2.5; i32 z = f; }",
        &["expected `i32`, found `f64`", "`(i32)value`"],
    );
}

/// `1e9`, `2.5e3`, `1e-3`: an exponent makes the number a float, like in Rust.
#[test]
fn float_literals_with_an_exponent() {
    let src = r#"
f64 fn f() { return 1e9; }
void fn main() {
    println("{0} {1} {2}", f(), 2.5e3, 1e-3);
    println("{0} {1} {2} {3}", 1E3, 1e+2, 1_0e0_2, 2.5e0_1);
    f32 a = 1e3;
    println("{0} {1} {2}", a, -1e2, 1e-9 * 1e9);
    println("{0} {1}", (i32)1e9, (u8)1e9);
    println("{0} {1}", 0x1e9, 0x1e+3);
    e9 := 4;
    println("{0}", 1+e9);
    t := ((1, 2), 3);
    println("{0} {1}", t.0.1, t.1);
    foreach (i in 1..2) { print("{0} ", i); }
    println("");
}
"#;
    let out = run_ok(src);
    assert_eq!(out, "1000000000 2500 0.001\n1000 100 1000 25\n1000 -100 1\n1000000000 255\n489 33\n5\n2 3\n1 2 \n");
}

#[test]
fn float_literals_with_an_exponent_are_never_integers() {
    check_err("void fn main() { i32 x = 1e9; }", &["expected `i32`, found `f64`", "`(i32)value`"]);
    check_err("void fn main() { i32[2] a = [1, 2]; b := a[1e0]; }", &["an index must be `usize`"]);
    check_err("void fn main() { t := (1, 2); x := t.0e3; }", &["has no element `0e3`"]);
    for bad in ["1e", "1e+"] {
        check_err(&format!("void fn main() {{ f64 x = {bad}; }}"), &["not valid here"]);
    }
}

#[test]
fn float_literals_must_fit() {
    check_err("void fn main() { f64 x = 1e400; }", &["literal `1e400` does not fit into `f64`"]);
    check_err("void fn main() { f32 x = -1e39; }", &["literal `1e39` does not fit into `f32`"]);
    check_err("void fn main() { x := (f32)1e39; }", &["literal `1e39` does not fit into `f32`"]);
}
