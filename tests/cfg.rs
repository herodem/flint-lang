//! Tests of `cfg(...)`, what the program is compiled for (Rust's `cfg!`), and of
//! `std::env::consts::OS`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_cfg_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in files {
        std::fs::write(dir.join(name), src).unwrap();
    }
    dir
}

/// (success, stdout, stderr), without colors.
fn flint(args: &[&str], dir: &Path) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).current_dir(dir).output().unwrap();
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = s.split('\u{1b}');
        let mut out = parts.next().unwrap_or("").to_string();
        parts.for_each(|p| out.push_str(p.split_once('m').map_or("", |x| x.1)));
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

#[test]
fn this_computer() {
    let dir = project(&[(
        "main.fl",
        r#"use std::env::consts;
const string SEP = cfg(targetOs = "windows") ? "\\" : "/";
const bool ON_WINDOWS = consts::OS == "windows";
void fn main() {
    println("{0} {1} {2}", consts::OS, SEP, ON_WINDOWS);
    if (cfg(windows)) { println("windows"); } else { println("other"); }
    println("{0} {1}", cfg(unix), cfg(not(unix)));
    println("{0} {1}", cfg(all(unix, not(targetOs = "macos"),)), cfg(any(targetOs = "linux", targetFamily = "windows")));
    println("{0} {1} {2}", cfg(all()), cfg(any()), cfg(targetPointerWidth = "64"));
    // Elsewhere `cfg` is a name like any other.
    cfg := [5, 6];
    println("{0}", cfg[1]);
}
"#,
    )]);
    let win = cfg!(windows);
    let expected = format!(
        "{} {} {win}\n{}\n{} {}\n{} {}\ntrue false {}\n6\n",
        std::env::consts::OS,
        std::path::MAIN_SEPARATOR,
        if win { "windows" } else { "other" },
        cfg!(unix),
        cfg!(not(unix)),
        cfg!(all(unix, not(target_os = "macos"))),
        cfg!(any(target_os = "linux", target_family = "windows")),
        cfg!(target_pointer_width = "64"),
    );
    for args in [&["run", "--interp", "main.fl"][..], &["run", "main.fl"]] {
        let (ok, out, err) = flint(args, &dir);
        assert!(ok, "{err}");
        assert_eq!(out, expected);
        assert!(!err.contains("runs in the interpreter") || err.contains("clang was not found"), "{err}");
    }
}

/// The answer is about the target, not about the computer that compiles; the
/// checks run while compiling.
#[test]
fn another_target() {
    let main = |os: &str, family: &str, arch: &str, bits: &str| {
        format!(
            r#"use std::env::consts;
void fn main() {{
    const {{ if (!cfg(all(targetOs = "{os}", {family}, targetArch = "{arch}", targetPointerWidth = "{bits}"))) {{ panic("wrong target"); }} }}
    const {{ if (consts::OS != "{os}") {{ panic("wrong name"); }} }}
}}
"#
        )
    };
    for (triple, os, family, arch, bits) in [
        ("aarch64-unknown-linux-gnu", "linux", "unix", "aarch64", "64"),
        ("arm64-apple-macosx14.0", "macos", "unix", "aarch64", "64"),
        ("x86_64-pc-windows-msvc", "windows", "windows", "x86_64", "64"),
        ("armv7-linux-androideabi", "android", "unix", "arm", "32"),
    ] {
        let toml = format!("[target]\ntriple = \"{triple}\"\n");
        let dir = project(&[("main.fl", &main(os, family, arch, bits)), ("flint.toml", &toml)]);
        let (ok, _, err) = flint(&["check", "main.fl"], &dir);
        assert!(ok, "{triple}: {err}");
        assert!(!err.contains("Warning"), "{err}");
    }
    // A chip has no system.
    let chip = "#![noStd]\nvoid fn main() { const { if (!cfg(all(targetOs = \"none\", not(unix), not(windows), targetPointerWidth = \"32\"))) { panic(\"wrong\"); } } }\n";
    let dir = project(&[("main.fl", chip), ("flint.toml", "[target]\ntriple = \"riscv32imc-unknown-none-elf\"\n")]);
    let (_, _, err) = flint(&["check", "main.fl"], &dir);
    assert!(!err.contains("wrong"), "{err}");
    // What is run is for this computer.
    let src = "void fn main() { println(\"{0}\", cfg(windows)); }\n";
    let other = if cfg!(windows) { "x86_64-unknown-linux-gnu" } else { "x86_64-pc-windows-msvc" };
    let dir = project(&[("main.fl", src), ("flint.toml", &format!("[target]\ntriple = \"{other}\"\n"))]);
    assert_eq!(flint(&["run", "--interp"], &dir).1, format!("{}\n", cfg!(windows)));
}

#[test]
fn mistakes() {
    let check = |src: &str| {
        let dir = project(&[("main.fl", src)]);
        let (ok, _, err) = flint(&["check", "main.fl"], &dir);
        (ok, err)
    };
    let bad = |cond: &str, wanted: &str| {
        let (ok, err) = check(&format!("void fn main() {{ b := {cond}; }}\n"));
        assert!(!ok && err.contains(wanted), "{cond}: {err}");
    };
    bad("cfg()", "`cfg` needs a condition");
    bad("cfg(target_os = \"linux\")", "`cfg` does not know `target_os`");
    bad("cfg(targetOs)", "`cfg` needs `= \"...\"` after `targetOs`");
    bad("cfg(targetOs = 3)", "`cfg` needs a text in quotes");
    bad("cfg(not(unix, windows))", "`not` in `cfg` needs one condition");
    bad("cfg(unix windows)", "`cfg` needs one condition");
    let (ok, err) = check("bool fn cfg(i32 a) { return true; }\nvoid fn main() { }\n");
    assert!(!ok && err.contains("a function cannot be named `cfg`"), "{err}");
    // A value that no system has is only a warning, like in Rust.
    let (ok, err) = check("void fn main() { println(\"{0}\", cfg(targetOs = \"Windows\")); }\n");
    assert!(ok && err.contains("`targetOs` is never `\"Windows\"`"), "{err}");
    // Both ways are checked, whatever the target is.
    let (ok, err) = check("void fn main() { if (cfg(windows)) { i32 a = \"x\"; } else { i32 b = \"x\"; } }\n");
    assert!(!ok && err.matches("mismatched types").count() == 2, "{err}");
}
