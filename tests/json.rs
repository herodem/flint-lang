//! `flint check --json`: machine-readable errors for editors.

use std::io::Write;
use std::process::{Command, Stdio};

fn check_json(src: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(["check", "--json", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(src.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[test]
fn ok_program_gives_empty_array() {
    let (ok, out) = check_json("void fn main() {\n    println(\"{0}\", 1);\n}\n");
    assert!(ok);
    assert_eq!(out, "[]");
}

#[test]
fn error_has_zero_based_position() {
    let (ok, out) = check_json("void fn main() {\n    println(\"{0}\", nope);\n}\n");
    assert!(!ok);
    assert!(out.starts_with("[{\"severity\":\"error\""), "{out}");
    assert!(out.contains("\"start\":{\"line\":1,\"col\":19}"), "{out}");
    assert!(out.contains("\"end\":{\"line\":1,\"col\":23}"), "{out}");
}

#[test]
fn columns_count_utf16_units() {
    let (ok, out) = check_json("void fn main() {\n    x := \"čau\"; println(\"{0}\", nope);\n}\n");
    assert!(!ok);
    // `nope` starts after `    x := "čau"; println("{0}", ` = 31 UTF-16 units
    assert!(out.contains("\"start\":{\"line\":1,\"col\":31}"), "{out}");
}

#[test]
fn syntax_error_is_reported() {
    let (ok, out) = check_json("void fn main( {\n}\n");
    assert!(!ok);
    assert!(out.contains("\"message\""), "{out}");
}
