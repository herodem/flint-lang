//! Bit operators `& | ^ ! << >>` and their compound assignments.


const TAG: &str = "bits";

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


#[test]
fn bit_operators_on_integers() {
    let out = run_ok(r#"
void fn main() {
    a := 12;
    b := 10;
    println("{0}", a & b);
    println("{0}", a | b);
    println("{0}", a ^ b);
    println("{0}", !a);
    println("{0}", 1 << 4);
    println("{0}", -16 >> 2);
    u8 m = 0xF0;
    println("{0}", !m);
    println("{0}", m >> 4);
    println("{0}", m << 1);
    u32 big = 0x80000000;
    println("{0}", big >> 31);
    println("{0}", a & 1 == 0);
    mut x := 5;
    x &= 4;
    x |= 3;
    x ^= 1;
    x <<= 2;
    x >>= 1;
    println("{0}", x);
    t := true;
    println("{0}", t ^ true);
    println("{0}", t | false);
    i64 n = 3;
    println("{0}", 1 << n);
}
"#);
    assert_eq!(out, "8\n14\n6\n-13\n16\n-4\n15\n15\n224\n1\ntrue\n12\nfalse\ntrue\n8\n");
}

#[test]
fn generics_still_close_with_two_angle_brackets() {
    let out = run_ok(r#"
use std::heap::List;
void fn main() {
    List<List<i32>> l = own List<List<i32>>::new();
    println("{0}", l.len());
    println("{0}", 8 >> 1 > 3);
}
"#);
    assert_eq!(out, "0\ntrue\n");
}

#[test]
fn shift_too_far_stops_the_program() {
    let err = run_fails("void fn main() {\n    mut s := 40;\n    println(\"{0}\", 1 << s);\n}\n");
    assert!(err.contains("shift by 40 bits"), "{err}");
}

#[test]
fn bit_operator_errors() {
    let err = check_err("void fn main() {\n    b := 5;\n    println(\"{0}\", ~b);\n}\n");
    assert!(err.contains("no `~` operator") && err.contains("`!x`"), "{err}");
    let err = check_err("void fn main() {\n    f := 1.5;\n    println(\"{0}\", !f);\n}\n");
    assert!(err.contains("`!` needs a `bool` or an integer"), "{err}");
    let err = check_err("void fn main() {\n    f := 1.5;\n    println(\"{0}\", f & 1.0);\n}\n");
    assert!(err.contains("operator `&` cannot be used with `f64`"), "{err}");
    let err = check_err("void fn main() {\n    f := 1.5;\n    println(\"{0}\", f << 1);\n}\n");
    assert!(err.contains("cannot apply `<<`"), "{err}");
}

#[test]
fn atomic_bit_assignments() {
    let out = run_ok(r#"
use std::sync::Atomic;
static Atomic<u32> F = own Atomic::new(0);
static Atomic<bool> B = own Atomic::new(false);
void fn main() {
    F |= 0b1010;
    F &= 0b0110;
    F ^= 1;
    println("{0}", F);
    B |= true;
    println("{0}", B);
}
"#);
    assert_eq!(out, "3\ntrue\n");
    let err = check_err("use std::sync::Atomic;\nstatic Atomic<u32> F = own Atomic::new(1);\nvoid fn main() {\n    F <<= 1;\n}\n");
    assert!(err.contains("`<<=` needs `ShlAssign`"), "{err}");
}

#[test]
fn own_type_with_bit_assign_traits() {
    let out = run_ok(r#"
struct Flags { u8 bits; }
impl BitOrAssign<u8> for Flags { void fn bitOrAssign(mut this, u8 value) { this.bits |= value; } }
impl ShlAssign<i32> for Flags { void fn shlAssign(mut this, i32 n) { this.bits <<= n; } }
void fn main() {
    mut f := own Flags { bits = 1 };
    f |= 4;
    f <<= 1;
    println("{0}", f.bits);
}
"#);
    assert_eq!(out, "10\n");
}
