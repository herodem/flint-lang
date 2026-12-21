//! `std::term`, `std::time`, `std::random`: runtime functions of the standard
//! library, the same in the interpreter and in native programs.

use std::path::PathBuf;
use std::process::{Command, Stdio};

const PROGRAM: &str = r#"
use std::term;
use std::term::{Key, Color};
use std::time;
use std::random;

void fn main() {
    random::seed(42);
    mut ok := true;
    for (mut i := 0; i < 1000; i++) {
        d := random::between(1, 6);
        if (d < 1 || d > 6) { ok = false; }
    }
    println("{0}", ok);
    println("{0}", random::below(1000));
    t0 := time::now();
    time::sleep(20);
    println("{0}", time::now() - t0 >= 20);
    term::color(Color::Red, Color::BrightBlue);
    term::write("red");
    term::resetColor();
    term::moveTo(2, 3);
    term::write(own String::from("|text|"));
    term::flush();
    println("");
    match (term::readKey()) {
        Key::None => { println("no key"); }
        _ => { println("a key?"); }
    }
}
"#;

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("flint_runtime_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("main.fl"), PROGRAM).unwrap();
    d
}

fn run(dir: &PathBuf, interp: bool) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint"));
    c.arg("run");
    if interp {
        c.arg("--interp");
    }
    let out = c.arg(dir.join("main.fl")).stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn runtime_functions_in_interpreter_and_native() {
    let d = dir();
    let expected_tail = "true\n\x1b[0m\x1b[31m\x1b[104mred\x1b[0m\x1b[4;3H|text|\nno key\n";
    let i = run(&d, true);
    assert!(i.starts_with("true\n"), "{i:?}");
    assert!(i.ends_with(expected_tail), "{i:?}");
    // Without clang `flint run` falls back to the interpreter: the same output.
    let n = run(&d, false);
    assert_eq!(i, n);
}

#[test]
fn runtime_functions_need_no_unsafe_but_c_names_stay_private() {
    let d = std::env::temp_dir().join(format!("flint_runtime_priv_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("main.fl"), "use std::term;\nvoid fn main() {\n    term::flint_term_clear();\n}\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(d.join("main.fl")).output().unwrap();
    assert!(!out.status.success());
}
