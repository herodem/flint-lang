//! `flint test`, `#[test]` and `assert`, `assertEq`, `assertNe`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn plain(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|c| *c == 'm');
        } else {
            out.push(c);
        }
    }
    out
}

fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_testing_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (name, text) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

/// (passed, stdout, stderr)
fn flint(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let r = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).current_dir(dir).output().unwrap();
    (r.status.success(), plain(&r.stdout), plain(&r.stderr))
}

/// `flint test main.fl` in the native program and in the interpreter.
fn both(src: &str, check: impl Fn(bool, &str, &str)) {
    let dir = project(&[("main.fl", src)]);
    for args in [&["test", "main.fl"][..], &["test", "main.fl", "--interp"]] {
        let (ok, out, err) = flint(&dir, args);
        check(ok, &out, &err);
    }
}

#[test]
fn report() {
    let src = "#[test]\nvoid fn adds() { println(\"hidden\"); assertEq(1 + 1, 2); }\n\
        #[test]\nvoid fn fails() { println(\"shown\"); assert(1 == 2, \"x is\", 5, true); }\n\
        #[test]\n#[ignore = \"slow\"]\nvoid fn later() { assert(false); }\n\
        #[test]\nResult<void, string> fn gives() { return Err(\"bad thing\"); }\n\
        #[test]\nResult<void, string> fn good() { return Ok(); }\n\
        void fn main() { println(\"main ran\"); }\n";
    both(src, |ok, out, err| {
        assert!(!ok);
        assert!(out.contains("running 5 tests"), "{out}{err}");
        for line in ["test adds ... ok", "test fails ... FAILED", "test later ... ignored, slow", "test gives ... FAILED", "test good ... ok"] {
            assert!(out.contains(line), "{line}\n{out}{err}");
        }
        assert!(out.contains("shown") && out.contains("panic: x is 5 true") && out.contains("bad thing"), "{out}");
        assert!(out.contains("assert(1 == 2, \"x is\", 5, true);"), "{out}");
        assert!(!out.contains("hidden") && !out.contains("main ran"), "{out}");
        assert!(out.contains("test result: FAILED. 2 passed; 2 failed; 1 ignored; 0 filtered out"), "{out}");
    });
}

#[test]
fn should_panic() {
    let src = "#[test] #[shouldPanic] void fn a1() { i32[2] v = [1, 2]; mut usize i = 1; i += 1; println(\"{0}\", v[i]); }\n\
        #[test] #[shouldPanic(expected = \"out of bounds\")] void fn a2() { i32[2] v = [1, 2]; mut usize i = 1; i += 1; println(\"{0}\", v[i]); }\n\
        #[test] #[shouldPanic(expected = \"nope\")] void fn a3() { panic(\"other\"); }\n\
        #[test] #[shouldPanic] void fn a4() { }\n";
    both(src, |ok, out, err| {
        assert!(!ok);
        for line in ["test a1 - should panic ... ok", "test a2 - should panic ... ok", "test a3 - should panic ... FAILED", "test a4 - should panic ... FAILED"] {
            assert!(out.contains(line), "{line}\n{out}{err}");
        }
        assert!(out.contains("expected: nope") && out.contains("did not panic as expected"), "{out}");
    });
}

/// As in Rust the tests run in threads of one program: they share `static`s, a panic
/// ends only its test, a crash ends all.
#[test]
fn one_program() {
    let src = "use std::sync::{Atomic, Ordering};\nstatic Atomic<i32> SEEN = own Atomic::new(0);\n\
        #[test] void fn c() { assertEq(SEEN.load(Ordering::SeqCst), 2); }\n#[test] void fn a() { SEEN += 1; panic(\"first\"); }\n#[test] void fn b() { SEEN += 1; }\n";
    let dir = project(&[("main.fl", src)]);
    for args in [&["test", "main.fl", "--test-threads", "1"][..], &["test", "main.fl", "--interp", "--test-threads", "1"]] {
        let (ok, out, err) = flint(&dir, args);
        assert!(!ok && out.contains("test a ... FAILED\ntest b ... ok\ntest c ... ok\n"), "{out}{err}");
    }
    let src = "use std::thread;\nuse std::sync::{Atomic, Ordering};\nstatic Atomic<i32> MET = own Atomic::new(0);\n\
        void fn meet() { MET += 1; while (MET.load(Ordering::SeqCst) < 2) { thread::yieldNow(); } }\n\
        #[test] void fn a() { meet(); }\n#[test] void fn b() { meet(); }\n\
        #[test] void fn child() { h := own thread::spawn(void fn() => { println(\"from child\"); }); h.join().unwrap(); }\n\
        #[test] void fn failing() { h := own thread::spawn(void fn() => { println(\"from other\"); }); h.join().unwrap(); assert(false); }\n";
    let dir = project(&[("main.fl", src)]);
    for interp in [&[][..], &["--interp"]] {
        let run = |more: &[&str]| flint(&dir, &[&["test", "main.fl"], interp, more].concat());
        let (_, out, err) = run(&["--test-threads", "2"]);
        assert!(out.contains("3 passed; 1 failed") && !out.contains("from child") && out.contains("---- failing ----\nfrom other\n"), "{out}{err}");
        let (_, out, _) = run(&["--no-capture"]);
        assert!(out.contains("from child"), "{out}");
    }
}

#[test]
fn crash() {
    let src = "#[test] void fn a() { }\n#[test] void fn b() { unsafe { *mut i32 p = (*mut i32)8; *p = 1; } }\n#[test] void fn c() { }\n";
    let dir = project(&[("main.fl", src)]);
    let (ok, out, err) = flint(&dir, &["test", "main.fl", "--test-threads", "1"]);
    assert!(!ok && out.contains("test a ... ok\ntest b ... FAILED\n") && err.contains("1 test(s) did not run"), "{out}{err}");
}

/// In the interpreter: an error that ends the program, in a test and in a thread of a test.
#[test]
fn crash_in_the_interpreter() {
    let head = "extern \"C\" u64 fn flint_thread_spawn(extern \"C\" void fn(*mut void) f, *mut void arg);\n\
        extern \"C\" void fn bad(*mut void arg) { panic(\"in C\"); }\nstruct D { i32 x; }\nimpl Drop for D { void fn drop(mut this) { panic(\"again\"); } }\n";
    for (body, msg) in [("d := own D { x = 1 }; panic(\"one\");", "again"), ("unsafe { flint_thread_spawn(bad, (*mut void)8); } while (true) { }", "in C")] {
        let src = format!("{head}#[test] void fn a() {{ }}\n#[test] void fn b() {{ {body} }}\n#[test] void fn c() {{ }}\n");
        let dir = project(&[("main.fl", &src)]);
        let (ok, out, err) = flint(&dir, &["test", "main.fl", "--interp", "--test-threads", "1"]);
        assert!(!ok && out.contains("test a ... ok\ntest b ... FAILED\n") && err.contains(msg) && err.contains("1 test(s) did not run"), "{out}{err}");
    }
}

/// The functions `flint test` captures the output with are for everyone.
#[test]
fn own_capture() {
    let src = "extern \"C\" *mut void fn flint_capture_new();\nextern \"C\" *mut void fn flint_capture_set(*mut void c);\n\
        extern \"C\" i64 fn flint_capture_text(*mut void c, *mut u8 buf, i64 cap);\nextern \"C\" void fn flint_capture_free(*mut void c);\n\
        void fn main() { unsafe {\n  c := flint_capture_new(); before := flint_capture_set(c);\n  println(\"hidden\"); eprint(\"too\");\n\
          flint_capture_set(before); mut u8[20] b = [0; 20];\n  println(\"{0} {1}\", flint_capture_text(c, &mut b[0], 20), b[0]);\n  flint_capture_free(c);\n} }\n";
    let dir = project(&[("main.fl", src)]);
    for args in [&["run", "main.fl"][..], &["run", "main.fl", "--interp"]] {
        let (ok, out, err) = flint(&dir, args);
        assert!(ok && out == "10 104\n" && err.is_empty(), "{out}{err}");
    }
}

/// The second value takes its type from the first one, like in Rust.
#[test]
fn assert_values() {
    let src = "use std::heap::List;\n#[derive(Debug)] struct P { i32 x; }\n\
        impl Equatable for P { bool fn equals(this, P o) { return this.x == o.x; } }\n\
        #[test] void fn all() {\n\
            s := \"abcd\"; assertEq(s.len(), 4); assertEq(4, s.len()); assertNe(s.len(), 5, \"len\", 5);\n\
            u8 k = 3; assertEq(k, 3); assertNe(k, 4); assertEq(-1.5, -1.5);\n\
            Option<u8> o = Some(3); assertEq(o, Some(3)); assertNe(o, None); assertNe(None, o);\n\
            String t = own \"abc\".toString(); assertEq(t, \"abc\"); assertEq(\"abc\", t); assertEq(t, t);\n\
            mut l := own List<u8>::new(); l.push(1); l.push(2); assertEq(l, [1, 2]); assertEq(l.slice(), [1, 2]);\n\
            i32[2] v = [1, 2]; assertEq(v, [1, 2]); assertEq(v[0..1], [1, 2]);\n\
            assertEq((1, \"a\"), (1, \"a\")); p := own P { x = 1 }; assertEq(p, P { x = 1 }); assertEq('a', 'a');\n\
        }\n\
        #[test] void fn shows() { u8 k = 3; assertEq(k, 4, \"round\", 7); }\n\
        #[test] void fn differs() { assertNe(\"a\", \"a\"); }\n";
    both(src, |_, out, err| {
        assert!(out.contains("test all ... ok"), "{out}{err}");
        assert!(out.contains("assertion `left == right` failed: round 7\n  left: 3\n right: 4"), "{out}{err}");
        assert!(out.contains("assertion `left != right` failed\n  left: \"a\"\n right: \"a\""), "{out}{err}");
    });
    // A wrong type is still an error.
    let dir = project(&[("main.fl", "void fn main() { u8 k = 3; assertEq(k, 300); }\n"), ("b.fl", "void fn main() { assertEq(1, \"a\"); }\n")]);
    for f in ["main.fl", "b.fl"] {
        assert!(!flint(&dir, &["check", f]).0, "{f}");
    }
}

/// Anyone can write such a function: nothing in it is only for the standard library.
#[test]
fn own_assert() {
    let src = "#[trackCaller]\nvoid fn assert<Args...>(bool ok, Args... args) where Args : Printable { if (!ok) { panic(\"mine\"); } }\n\
        #[trackCaller]\nvoid fn same<T, U>(T a, U b) where T : Equatable<U> { if (!(a == b)) { panic(\"not same\"); } }\n\
        #[test] void fn x() { same(\"ab\".len(), 2); assert(false, 1); }\n";
    both(src, |_, out, err| assert!(out.contains("panic: mine") && out.contains("assert(false, 1);"), "{out}{err}"));
}

const PHYSICS: &str = "pub i32 fn fall(i32 t) { return half(10 * t * t); }\ni32 fn half(i32 x) { return x / 2; }\n\
    #[test] void fn halves() { assertEq(half(8), 4); }\n#[test] void fn falls() { assertEq(fall(2), 20); }\n";

#[test]
fn modules_and_tests_folder() {
    let dir = project(&[
        ("flint.toml", "[project]\nname = \"game\"\n"),
        ("main.fl", "use physics;\nuse std::fs;\nvoid fn main() { println(\"{0}\", physics::fall(1)); }\n#[test] void fn top() { assertEq(fs::readToString(\"data.txt\").unwrap(), \"abc\"); }\n"),
        ("physics.fl", PHYSICS),
        ("data.txt", "abc"),
        ("tests/whole.fl", "use physics;\n#[test] void fn outside() { assertEq(physics::fall(4), 80); }\n"),
    ]);
    let (ok, out, err) = flint(&dir, &["test"]);
    assert!(ok, "{out}{err}");
    for line in ["test physics::halves ... ok", "test physics::falls ... ok", "test top ... ok", "test outside ... ok", "3 passed", "1 passed"] {
        assert!(out.contains(line), "{line}\n{out}{err}");
    }
    assert_eq!(out.matches("physics::halves").count(), 1, "{out}");
    let (ok, out, _) = flint(&dir, &["test", "main.fl", "hal"]);
    assert!(ok && out.contains("1 passed; 0 failed; 0 ignored; 2 filtered out"), "{out}");
    let (ok, out, _) = flint(&dir, &["test", "physics.fl", "--exact", "halves"]);
    assert!(ok && out.contains("1 passed; 0 failed; 0 ignored; 1 filtered out"), "{out}");
    let (_, out, _) = flint(&dir, &["test", "main.fl", "--list"]);
    assert!(out.contains("physics::halves: test\n") && out.contains("3 test(s)"), "{out}");
    let (ok, out, err) = flint(&dir, &["check", "tests/whole.fl"]);
    assert!(ok, "{out}{err}");
    // One failure anywhere fails the command.
    std::fs::write(dir.join("tests/a.fl"), "#[test] void fn no() { assert(false); }\n").unwrap();
    let (ok, out, _) = flint(&dir, &["test"]);
    assert!(!ok && out.contains("test outside ... ok"), "{out}");
}

/// Outside `flint test` a test is not part of the program, but `check` looks at it.
#[test]
fn left_out() {
    let dir = project(&[
        ("main.fl", "#[test] void fn wrong() { i32 x = \"a\"; }\nvoid fn main() { println(\"{0}\", cfg(test)); }\n"),
        ("lib.fl", "#[test] void fn on() { assert(cfg(test)); }\nvoid fn main() { on(); }\n"),
        ("c.fl", "#[test] void fn on() { assert(cfg(test)); }\n"),
        ("e.fl", "void fn main() { }\n"),
    ]);
    let (ok, out, err) = flint(&dir, &["run", "main.fl"]);
    assert!(ok && out == "false\n", "{out}{err}");
    assert!(!flint(&dir, &["check", "main.fl"]).0);
    assert!(!flint(&dir, &["run", "lib.fl"]).0);
    let (ok, out, err) = flint(&dir, &["test", "c.fl"]);
    assert!(ok, "{out}{err}");
    let (ok, out, _) = flint(&dir, &["test", "e.fl"]);
    assert!(ok && out.contains("running 0 tests"), "{out}");
}

/// A module for a chip is tested on this computer.
#[test]
fn no_std_program() {
    let src = "#![noStd]\n#![noMain]\n#[panicHandler]\nvoid fn onPanic(PanicInfo info) { while (true) { } }\n\
        #[test] void fn t() { assertEq(1 + 1, 2); }\n#[test] void fn u() { assert(false, \"x\", 1); }\n";
    both(src, |ok, out, err| assert!(!ok && out.contains("test t ... ok") && out.contains("panic: x 1"), "{out}{err}"));
}

#[test]
fn wrong_attributes() {
    for (src, msg) in [
        ("#[test] void fn a(i32 x) { }", "a test cannot have parameters"),
        ("#[test] void fn a<T>() { }", "a test cannot have type parameters"),
        ("#[test] struct A { i32 x; }", "`#[test]` is written before a function"),
        ("#[ignore] void fn a() { }", "`#[ignore]` is for tests"),
        ("#[test] #[test] void fn a() { }", "`test` is written twice"),
        ("#[test] #[ignore(x)] void fn a() { }", "write `#[ignore]`"),
        ("#[test] #[shouldPanic(\"x\")] void fn a() { }", "write `#[shouldPanic]`"),
        ("#[test] #[shouldPanic] Result<void, string> fn a() { return Ok(); }", "returns nothing"),
        ("void fn b() { #[test] void fn a() { } a(); }", "a function inside another one cannot be a test"),
        ("#[test] bool fn a() { return true; }", "a test cannot return `bool`"),
    ] {
        let dir = project(&[("main.fl", &format!("{src}\nvoid fn main() {{ }}\n"))]);
        let (ok, _, err) = flint(&dir, &["check", "main.fl"]);
        assert!(!ok && err.contains(msg), "{src}\n{err}");
    }
}
