//! Tests of `//` and `/* */` comments.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_comment_test_{}_{n}.fl", std::process::id()));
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


/// Runs `flint check --json` on `src` (through stdin) and returns stdout.
fn check_json(src: &str) -> String {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(["check", "--json", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(src.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn block_comment_on_one_line() {
    let out = run_ok(r#"
void fn main() {
    println("{0}", 1 /* inside */ + 2); /* after */
    x := 6 /*a*/ / /*b*/ 3;
    println("{0}", x);
}
"#);
    assert_eq!(out, "3\n2\n");
}

#[test]
fn block_comment_over_lines() {
    let out = run_ok(r#"
/*
   A program header
   over several lines. // not a line comment here
   * stars inside are fine **
*/
void fn main() {
    /* println("{0}", 1);
       println("{0}", 2); */
    println("{0}", 3);
}
"#);
    assert_eq!(out, "3\n");
}

#[test]
fn block_comment_inside_line_comment_and_string() {
    let out = run_ok(r#"
void fn main() {
    // a line comment with /* is ignored
    println("/* not a comment */");
}
"#);
    assert_eq!(out, "/* not a comment */\n");
}

#[test]
fn block_comments_do_not_nest() {
    // The first `*/` ends the comment, as in C#.
    check_err(r#"
void fn main() {
    /* outer /* inner */ still outer */
}
"#, &["`*/` without a matching `/*`", "do not nest"]);
}

#[test]
fn unterminated_block_comment() {
    check_err(r#"
void fn main() {
    println("{0}", 1);
    /* never closed
    println("{0}", 2);
}
"#, &["unterminated block comment", "this comment is never closed", ":4:5"]);
}

#[test]
fn slash_star_slash_is_not_closed() {
    check_err("void fn main() { /*/ println(\"{0}\", 1); }\n", &["unterminated block comment"]);
}

#[test]
fn stray_comment_end() {
    check_err(r#"
void fn main() {
    println("{0}", 1); */
}
"#, &["`*/` without a matching `/*`", ":3:24"]);
}

#[test]
fn positions_after_multiline_comment() {
    // Line/column of an error after a multi-line comment stay correct (0-based in JSON).
    let json = check_json("void fn main() {\n    /* a\n       b */ x := 1 + true;\n}\n");
    assert!(json.contains(r#""start":{"line":2,"col":17}"#), "{json}");
    let json = check_json("void fn main() {\n  /* open\n\n}\n");
    assert!(json.contains("unterminated block comment"), "{json}");
    assert!(json.contains(r#""start":{"line":1,"col":2},"end":{"line":1,"col":4}"#), "{json}");
}
