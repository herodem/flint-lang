//! Tests of `char`, character and byte literals, octal numbers and `.len`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_chars_test_{}_{n}.fl", std::process::id()));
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
fn char_literals_and_escapes() {
    let out = run_both(
        r#"
void fn main() {
    c := 'A';
    char smile = '\u{1F600}';
    println(c);
    println(smile);
    println('\'');
    println('\\');
    println((u32)'\n');
    println((u32)'\x41');
    println("{0}{1}{2}", 'a', 'b', 'č');
    println("it\'s \u{263A} \x41");
}
"#,
    );
    assert_eq!(out, "A\n😀\n'\n\\\n10\n65\nabč\nit's ☺ A\n");
}

#[test]
fn chars_compare_cast_and_copy() {
    let out = run_both(
        r#"
copy struct Key { char c; i32 code; }

char fn later(char a, char b) {
    return a > b ? a : b;
}

void fn main() {
    mut c := 'a';
    d := c;
    c = 'b';
    println(d);
    println(c == 'b');
    println('a' < 'b');
    println(later('x', 'q'));
    println((char)65);
    b := (u8)200;
    println((u32)(char)b);
    println((u8)'\u{1F600}');
    println((i64)'č');
    k := Key { c = 'z', code = 1 };
    k2 := k;
    println(k2.c);
    println('a'.toString());
    println('a'.compare('b'));
    letters := ['x', 'y', 'z'];
    println(letters.len);
}
"#,
    );
    assert_eq!(out, "a\ntrue\ntrue\nx\nA\n200\n0\n269\nz\na\n-1\n3\n");
}

#[test]
fn byte_literals_and_octal_numbers() {
    let out = run_both(
        r#"
void fn main() {
    b := b'A';
    u8 nl = b'\n';
    println(b);
    println(nl);
    println(b'\xFF');
    println(b + 1);
    println(0o17);
    println(0o7_7);
    u8 m = 0o377;
    println(m);
}
"#,
    );
    assert_eq!(out, "65\n10\n255\n66\n15\n63\n255\n");
}

#[test]
fn byte_literal_is_a_u8() {
    check_err(
        r#"
void fn main() {
    i32 x = b'A';
}
"#,
        &["expected `i32`, found `u8`"],
    );
}

#[test]
fn only_bytes_cast_to_char() {
    check_err(
        r#"
void fn main() {
    n := 66;
    c := (char)n;
}
"#,
        &["cannot cast `i32` to `char`", "char::fromU32"],
    );
    check_err(
        r#"
void fn main() {
    c := (char)300;
}
"#,
        &["does not fit"],
    );
    check_err(
        r#"
void fn main() {
    f := (f64)'a';
}
"#,
        &["cannot cast `char` to `f64`"],
    );
}

#[test]
fn bad_character_literals() {
    let (ok, _, err) = flint("check", "void fn main() { c := 'ab'; }\n");
    assert!(!ok, "accepted");
    assert!(!err.is_empty());
    let (ok, _, _) = flint("check", "void fn main() { c := '\\u{110000}'; }\n");
    assert!(!ok, "accepted a value above the last Unicode character");
    let (ok, _, _) = flint("check", "void fn main() { c := b'č'; }\n");
    assert!(!ok, "accepted a non-ASCII byte literal");
}

#[test]
fn length_is_now_len() {
    check_err(
        r#"
void fn main() {
    a := [1, 2, 3];
    println(a.length);
}
"#,
        &["`.length` is now called `.len`", "write `a.len`"],
    );
    check_err(
        r#"
void fn main() {
    s := own String::from("ahoj");
    println(s.length());
}
"#,
        &["has no method `length`"],
    );
    check_err(
        r#"
use std::heap::List;
void fn main() {
    l := own List<i32>::of([1, 2]);
    println(l.len);
}
"#,
        &["`len` is a method: write `len()`"],
    );
    let out = run_both(
        r#"
use std::heap::List;
use std::heapless;
void fn main() {
    a := [1, 2, 3];
    println(a.len);
    println(a[0..1].len);
    l := own List<i32>::of([1, 2]);
    println(l.len());
    s := own String::from("ahoj");
    println(s.len());
    mut h := own heapless::String<8>::from("abc");
    println(h.len());
}
"#,
    );
    assert_eq!(out, "3\n2\n2\n4\n3\n");
}
