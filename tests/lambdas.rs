//! Tests of lambdas and of the error for a missing `;` before `}`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_lambda_test_{}_{n}.fl", std::process::id()));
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
fn lambda_block_and_short_form() {
    let out = run_ok(r#"
type Del1 = f32 fn(f32);

void fn main() {
    f1 := f32 fn(f32 r) => { return r * 2.0; };
    f2 := f32 fn(f32 a) => a + 2.0;
    Del1 d = f1;
    println("{0}", f1(2.5));
    println("{0}", f2(1.5));
    println("{0}", d(4.0));
}
"#);
    assert_eq!(out, "5\n3.5\n8\n");
}

#[test]
fn lambda_passed_to_method() {
    let out = run_ok(r#"
type Del1 = f32 fn(f32);
struct Tank { f32 level; }
impl Tank {
    void fn fill(mut this, Del1 d, f32 n) { this.level += d(n); }
}
void fn main() {
    mut t := own Tank { level = 1.0 };
    t.fill(f32 fn(f32 r) => { return r * 2.0; }, 10.0);
    println("{0}", t.level);
}
"#);
    assert_eq!(out, "21\n");
}

#[test]
fn missing_semicolon_after_return_in_lambda() {
    check_err(
        r#"
void fn main() {
    f1 := f32 fn(f32 r) => { return r * 2.0 };
    println("{0}", f1(1.0));
}
"#,
        &["missing `;`", "3:45"],
    );
}

#[test]
fn missing_semicolon_before_closing_brace() {
    check_err("void fn main() {\n    println(\"{0}\", 1)\n}\n", &["missing `;`"]);
    check_err("i32 fn f() {\n    return 1\n}\nvoid fn main() { println(\"{0}\", f()); }\n", &["missing `;`"]);
    check_err("void fn main() {\n    mut i := 0;\n    while (i < 3) { i++ }\n}\n", &["missing `;`"]);
}
