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
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(match cmd { "run" => vec!["run", "--interp"], "native" => vec!["run"], c => vec![c] }).arg(&path).output().unwrap();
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
        assert!(err.contains(&format!("`main` cannot return `{ty}`")), "{ty}: {err}");
        assert!(err.contains("i32 fn main()"), "{ty}: {err}");
    }
}

#[test]
fn main_with_parameters_is_rejected() {
    let (code, _, err) = flint("check", "i32 fn main(i32 x) { return x; }");
    assert_eq!(code, 1);
    assert!(err.contains("`main` must not have parameters"), "{err}");
}

/// Runs the program natively (without clang: in the interpreter) and in the interpreter; both must agree.
fn run_both(src: &str) -> (i32, String, String) {
    let a = flint("native", src);
    let b = flint("run", src);
    assert_eq!((a.0, &a.1), (b.0, &b.1), "native: {}\ninterpreter: {}", a.2, b.2);
    assert!(!a.2.contains("native build failed"), "{}", a.2);
    a
}

#[test]
fn main_returns_a_result() {
    let main = |body: &str| format!("Result<void, string> fn work(i32 n) {{ return n > 0 ? Ok() : Err(\"too small\"); }}\nResult<void, string> fn main() {{ println(\"start\"); {body} return Ok(); }}");
    let (code, out, _) = run_both(&main("try work(1);"));
    assert_eq!((code, out.as_str()), (0, "start\n"));
    // The error goes to stderr, like in Rust.
    let (code, out, err) = run_both(&main("try work(0); println(\"never\");"));
    assert_eq!((code, out.as_str()), (1, "start\n"));
    assert!(err.contains("Error: too small"), "{err}");
}

#[test]
fn main_returns_a_result_with_an_owned_error_or_an_exit_code() {
    let src = "use std::fs; use std::io::Error;\nown Result<void, Error> fn main() { text := try fs::readToString(\"no-such-file.txt\"); println(\"{0}\", text); return Ok(); }";
    let (code, out, err) = run_both(src);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.contains("Error: "), "{err}");
    assert_eq!(run_both("Result<i32, string> fn main() { n := try i32::parse(\"42\"); return Ok(n); }").0, 42);
    assert_eq!(run_both("type Done = Result<void, string>; Done fn main() { return Err(\"x\"); }").0, 1);
}

#[test]
fn main_returns_a_type_of_the_program() {
    let status = "enum Status { Good, Bad } impl Termination for Status { i32 fn report(own this) { match (this) { Good => { return 0; } Bad => { return 3; } } } }\n";
    assert_eq!(run_both(&format!("{status}Status fn main() {{ return Status::Bad; }}")).0, 3);
    assert_eq!(run_both(&format!("{status}Result<Status, string> fn main() {{ return Ok(Status::Bad); }}")).0, 3);
    // The values are cleaned up: those of `main` before `report`, its result after it.
    let src = "struct D { i32 x; } impl Drop for D { void fn drop(mut this) { println(\"drop {0}\", this.x); } }\n\
               impl Termination for D { i32 fn report(own this) { println(\"report\"); return this.x; } }\n\
               own D fn main() { d := own D { x = 1 }; return D { x = 5 }; }";
    let (code, out, _) = run_both(src);
    assert_eq!((code, out.as_str()), (5, "drop 1\nreport\ndrop 5\n"));
}

#[test]
fn main_result_needs_termination() {
    let err = |src: &str| {
        let (code, _, err) = flint("check", src);
        assert_eq!(code, 1);
        err
    };
    let e = err("struct E { i32 x; } own Result<void, E> fn main() { return Err(E { x = 1 }); }");
    assert!(e.contains("`main` cannot return `Result<void, E>`") && e.contains("`E` needs `impl Printable`"), "{e}");
    let e = err("Result<string, string> fn main() { return Err(\"a\"); }");
    assert!(e.contains("`Result<void, string>`"), "{e}");
    let e = err("impl Termination for Result<u8, string> { i32 fn report(own this) { return 1; } } void fn main() { }");
    assert!(e.contains("only the standard library may write this impl"), "{e}");
}

#[test]
fn a_panic_in_a_main_with_a_result_exits_with_one() {
    let (code, _, err) = run_both("Result<void, string> fn main() { i32[2] a = [1, 2]; mut usize i = 1; i += 1; println(\"{0}\", a[i]); return Ok(); }");
    assert_eq!(code, 1);
    assert!(err.contains("out of bounds"), "{err}");
}

#[test]
fn eprint_writes_to_stderr() {
    let (code, out, err) = run_both("void fn main() { println(\"out\"); eprint(\"{0}, \", 1); eprintln(\"{0}\", \"two\"); }");
    assert_eq!((code, out.as_str()), (0, "out\n"));
    assert!(err.contains("1, two\n"), "{err}");
}
