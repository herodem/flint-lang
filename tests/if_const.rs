//! `if const (T : Trait) { ... }`: whether a type has a trait, known when compiling.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_if_const_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// Runs `flint <cmd>` on `main.fl` of the folder: (success, stdout, stderr without colors).
fn flint(dir: &Path, cmd: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(dir.join("main.fl")).output().unwrap();
    let strip = |b: &[u8]| {
        let mut out = String::new();
        let mut color = false;
        for c in String::from_utf8_lossy(b).replace("\r\n", "\n").chars() {
            match c {
                '\u{1b}' => color = true,
                'm' if color => color = false,
                _ if color => {}
                _ => out.push(c),
            }
        }
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_files(files: &[(&str, &str)]) -> String {
    let dir = project(files);
    let (ok, out, err) = flint(&dir, "run --interp");
    assert!(ok, "program failed:\n{err}");
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, native, err) = flint(&dir, "run");
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Checks that the program is rejected and that every expected text is in the messages.
fn fails_files(files: &[(&str, &str)], expected: &[&str]) {
    let dir = project(files);
    let (ok, _, err) = flint(&dir, "check");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ok, "expected an error");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}


fn run(src: &str) -> String {
    run_files(&[("main.fl", src)])
}

fn fails(src: &str, expected: &[&str]) {
    fails_files(&[("main.fl", src)], expected);
}

/// In functions, methods of generic types and packs; also traits that come from a blanket impl.
#[test]
fn chooses_by_the_type() {
    let out = run(r##"trait Loud { i32 fn volume(this); }
struct Dog { i32 v; }
struct Cat { i32 v; }
impl Loud for Dog { i32 fn volume(this) { return this.v; } }
struct Wrap<T> { T x; }
impl<T> Loud for Wrap<T> where T : Loud { i32 fn volume(this) { return this.x.volume() + 100; } }

i32 fn vol<T>(T x) {
    if const (T : Loud) {
        return x.volume();
    } else {
        return -1;
    }
}
void fn show<T>(T x) where T : Equatable {
    if const (T : Printable) { println("printable {0}", x); }

}
void fn all<Args...>(Args... args) {
    foreach (a in args) {
        if const (Args : Loud) { println("loud {0}", a.volume()); } else { println("quiet"); }
    }
}
struct Holder<T> { T x; }
impl<T> Holder<T> {
    i32 fn v(this) { if const (T : Loud) { return this.x.volume(); } return 0; }
}
void fn main() {
    println("{0} {1}", vol(Dog { v = 5 }), vol(Cat { v = 5 }));
    println("{0} {1}", vol(Wrap { x = Dog { v = 5 } }), vol(Wrap { x = 3 }));
    println("{0}", vol("text"));
    all(Dog { v = 1 }, 5, Cat { v = 2 }, Wrap { x = Dog { v = 2 } });
    h := own Holder { x = Dog { v = 9 } };
    k := own Holder { x = 5 };
    println("{0} {1}", h.v(), k.v());
    show(3);
    show("s");
}
"##);
    assert_eq!(out, r##"5 -1
105 -1
-1
loud 1
quiet
quiet
loud 102
9 0
printable 3
printable s
"##);
}

/// In a `const { }` block it checks the types at the call, also through other functions.
#[test]
fn checks_at_the_call() {
    fails(
        r##"trait Loud { i32 fn volume(this); }
struct Dog { i32 v; }
impl Loud for Dog { i32 fn volume(this) { return this.v; } }
void fn need<Args...>(Args... args) {
    const { foreach (a in args) { if const (Args : Loud) { } else { panic("not loud"); } } }
}
void fn outer<Args...>(Args... args) { need(args...); }
void fn one<T>(T x) { const { if const (T : Loud) { } else { panic("one: not loud"); } } }
void fn two<T>(T x) { one(x); }
void fn main() {
    outer(Dog { v = 1 });
    two(Dog { v = 1 });
    outer(Dog { v = 1 }, 5);
    two(6);
}
"##,
        &["a check of `need` that runs when compiling fails: not loud", "a check of `one` that runs when compiling fails: one: not loud", "`i32` does not have the trait `Loud`", "`T` does not have the trait `Loud`"],
    );
}

#[test]
fn mistakes() {
    fails(
        r##"trait Loud { i32 fn volume(this); }
i32 fn f<T>(T x) {
    if const (T : Loud) { } else { return x.volume(); }
    if const (i32 : Loud) { }
    if const (T : Copy) { }
    if const (T : Nope) { }
    return 0;
}
void fn main() { f(1); }
"##,
        &["`T` has no method `volume`", "`i32` is not a type parameter here", "`if const` cannot ask for `Copy` (yet)", "cannot find trait `Nope`"],
    );
    fails("void fn f<T>(T x) { bool b = const (T : Printable); }\nvoid fn main() { }", &["expected"]);
    fails(
        "void fn f<Args...>(Args... args) { const { foreach (a in args) { i32 x = a; } } }\nvoid fn main() { f(1); }",
        &["`a` is a value of the running program"],
    );
}
