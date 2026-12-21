//! `main` may be `void fn main()` or `i32 fn main()`; the i32 value is the exit code.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint <cmd> <file>`; returns (exit code, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (i32, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf =
        std::env::temp_dir().join(format!("flint_main_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] }).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

#[test]
fn void_main_exits_with_zero() {
    let (code, out, _) = flint("run", "void fn main() { println(\"hi\"); }");
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "hi");
}

#[test]
fn i32_main_returns_exit_code() {
    let (code, out, _) = flint("run", "i32 fn main() { println(\"hi\"); return 3; }");
    assert_eq!(code, 3);
    assert_eq!(out.trim(), "hi");
    assert_eq!(flint("run", "i32 fn main() { return 0; }").0, 0);
}

#[test]
fn i32_main_exit_code_from_computation() {
    let src = "i32 fn count() { return 2 + 5; }\ni32 fn main() { n := count(); if (n > 5) { return n; } return 0; }";
    assert_eq!(flint("run", src).0, 7);
}

#[test]
fn runtime_error_still_exits_with_one() {
    let (code, _, err) = flint("run", "i32 fn main() { a := 0; return 10 / a; }");
    assert_eq!(code, 1);
    assert!(err.contains("Runtime error"), "{err}");
}

#[test]
fn other_main_return_types_are_rejected() {
    for ty in ["i64", "u8", "bool", "string"] {
        let (code, _, err) = flint("check", &format!("{ty} fn main() {{ return 0; }}"));
        assert_eq!(code, 1, "{ty}");
        assert!(err.contains("`main` must return `void` or `i32`"), "{ty}: {err}");
        assert!(err.contains("i32 fn main()"), "{ty}: {err}");
    }
}

#[test]
fn main_with_parameters_is_rejected() {
    let (code, _, err) = flint("check", "i32 fn main(i32 x) { return x; }");
    assert_eq!(code, 1);
    assert!(err.contains("`main` must not have parameters"), "{err}");
}
