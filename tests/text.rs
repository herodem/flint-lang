//! Tests of text slices `s[a..b]`, `$` through `Len`, bytes `s[i]` and trait impls for built-in types.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_text_test_{}_{n}.fl", std::process::id()));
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

/// Runs the program in the interpreter (and natively); it must fail with `expected`.
fn run_fails(src: &str, expected: &str) {
    let (ok, _, err) = flint("run --interp", src);
    assert!(!ok, "program did not fail");
    assert!(err.contains(expected), "expected `{expected}` in:\n{err}");
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, _, err) = flint("run", src);
        assert!(!ok, "native program did not fail");
        assert!(err.contains(expected), "expected `{expected}` in native:\n{err}");
    }
}

#[test]
fn text_slices_and_bytes() {
    let out = run_both(
        r#"
void fn main() {
    s := "Ahoj světe";
    println(s[0..3]);
    println(s[5..$]);
    println(s[0..<4]);
    println(s.len());
    println(s[0]);
    println(s[$]);
    t := s[5..$];
    println(t[0..<1]);
    e := "";
    println(e[0..<0].len());
}
"#,
    );
    assert_eq!(out, "Ahoj\nsvěte\nAhoj\n11\n65\n101\ns\n0\n");
}

#[test]
fn slice_inside_a_character_panics() {
    run_fails(
        r#"
void fn main() {
    s := "Ahoj světe";
    println(s[0..7]);
}
"#,
        "byte 8 is inside a character",
    );
}

#[test]
fn text_slice_out_of_bounds_panics() {
    run_fails(
        r#"
void fn main() {
    s := "Ab";
    println(s[1..5]);
}
"#,
        "out of bounds",
    );
}

#[test]
fn text_byte_out_of_bounds_panics() {
    run_fails(
        r#"
void fn main() {
    s := "Ab";
    println(s[5]);
}
"#,
        "index 5 is out of bounds",
    );
}

#[test]
fn own_type_with_range_index_and_len_gets_dollar() {
    let out = run_both(
        r#"
struct Row { i32[5] cells; }
impl Len for Row { usize fn len(this) { return 5; } }
impl Index<usize> for Row {
    type Output = i32;
    i32 fn index(this, usize i) { return this.cells[i]; }
}
impl Index<Range<usize>> for Row {
    type Output = usize;
    usize fn index(this, Range<usize> r) { return r.end - r.start; }
}
void fn main() {
    r := own Row { cells = [1, 2, 3, 4, 5] };
    println(r[$]);
    println(r[1..$]);
    println(r[0..<2]);
}
"#,
    );
    assert_eq!(out, "5\n4\n2\n");
}

#[test]
fn dollar_needs_len() {
    check_err(
        r#"
struct Row { i32 a; }
impl Index<usize> for Row {
    type Output = i32;
    i32 fn index(this, usize i) { return this.a; }
}
void fn main() {
    r := own Row { a = 1 };
    println(r[$]);
}
"#,
        &["Len"],
    );
}

#[test]
fn traits_for_built_in_types() {
    let out = run_both(
        r#"
trait Twice { i32 fn twice(this); }
impl Twice for i32 { i32 fn twice(this) { return this * 2; } }
trait Shout { void fn shout(this); }
impl Shout for string { void fn shout(this) { println(this + "!"); } }
i32 fn make() { return 7; }
void fn main() {
    println(5.twice());
    println(make().twice());
    x := 4;
    println(x.twice());
    "hi".shout();
    s := "x";
    s.shout();
}
"#,
    );
    assert_eq!(out, "10\n14\n8\nhi!\nx!\n");
}

#[test]
fn built_in_type_cannot_get_own_methods() {
    check_err(
        r#"
impl string { void fn shout(this) { } }
void fn main() { }
"#,
        &["impl string", "trait"],
    );
}

#[test]
fn orphan_rule_for_std_trait_and_built_in_type() {
    check_err(
        r#"
impl Equatable for string { bool fn equals(this, string o) { return true; } }
void fn main() { }
"#,
        &["both the trait and the type come from the standard library"],
    );
}

#[test]
fn std_trait_with_own_type_argument_is_allowed() {
    let out = run_both(
        r#"
struct Pick { i32 at; }
impl Index<Pick> for string {
    type Output = u8;
    u8 fn index(this, Pick p) { return this[(usize)p.at]; }
}
void fn main() {
    println("abc"[Pick { at = 1 }]);
}
"#,
    );
    assert_eq!(out, "98\n");
}

#[test]
fn text_methods() {
    let out = run_both(
        r#"
void fn main() {
    s := "  Ahoj světe \n";
    println("[{0}]", s.trim());
    println("[{0}]", s.trimEnd());
    t := s.trim();
    println(t.find("světe"));
    println(t.find("x"));
    println(t.contains("oj"));
    println(t.startsWith("Ah"));
    println(t.endsWith("te"));
    println(t.get(0..3));
    println(t.get(0..<8));
    println(t.get(5..<t.len()));
    a, b := t.splitAt(4);
    println("[{0}|{1}]", a, b);
    println(t.bytes().len);
    println(t.bytes()[0]);
    println("".isEmpty());
    println(t.isCharBoundary(8));
    name := own String::from("  Jan ");
    println("[{0}]", name.trim());
    println(own "Ahoj Světe".toAsciiUppercase());
    println(own name.toAsciiLowercase());
}
"#,
    );
    assert_eq!(
        out,
        "[Ahoj světe]\n[  Ahoj světe]\nSome(5)\nNone\ntrue\ntrue\ntrue\nSome(Ahoj)\nNone\nSome(světe)\n[Ahoj| světe]\n11\n65\ntrue\nfalse\n[Jan]\nAHOJ SVěTE\n  jan \n"
    );
}

#[test]
fn char_methods() {
    let out = run_both(
        r#"
void fn main() {
    println('x'.toAsciiUppercase());
    println('Q'.toAsciiLowercase());
    println('5'.isAsciiDigit());
    println('é'.isAsciiAlphabetic());
    println(' '.isWhitespace());
    println('\u{3000}'.isWhitespace());
    println('č'.lenUtf8());
}
"#,
    );
    assert_eq!(out, "X\nq\ntrue\nfalse\ntrue\ntrue\n2\n");
}

#[test]
fn split_at_inside_a_character_panics() {
    run_fails(
        r#"
void fn main() {
    a, b := "čau".splitAt(1);
    println(a);
}
"#,
        "inside a character",
    );
}

#[test]
fn a_global_of_the_program_does_not_clash_with_std_locals() {
    let out = run_both(
        r#"
use std::heap::List;
static i32 v = 1;
static i32 code = 2;
void fn main() {
    l := own List<i32>::of([1, 2]);
    println(l.len());
    println(" x ".trim());
}
"#,
    );
    assert_eq!(out, "2\nx\n");
}
