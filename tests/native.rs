//! `flint build`: native executables through LLVM IR and clang, with an
//! incremental per-module cache. Skipped when clang is not installed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// A fresh project folder with the given files.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_native_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in files {
        std::fs::write(dir.join(name), src).unwrap();
    }
    dir
}

/// `flint build main.fl` in `dir`: (exit code, stdout, stderr).
fn build(dir: &Path) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg("build")
        .arg(dir.join("main.fl"))
        .arg("-o")
        .arg(dir.join("app.exe"))
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

fn run(dir: &Path) -> (i32, String) {
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"))
}

#[test]
fn hello_world_native() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() {\n    println(\"Ahoj!\");\n    println(\"a \\\"b\\\"\\tc\");\n}\n")]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(run(&dir), (0, "Ahoj!\na \"b\"\tc\n".to_string()));
}

#[test]
fn i32_main_gives_exit_code() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "i32 fn main() { println(\"x\"); return 5; }")]);
    assert_eq!(build(&dir).0, 0);
    assert_eq!(run(&dir), (5, "x\n".to_string()));
}

#[test]
fn modules_and_incremental_rebuild() {
    if !have_clang() {
        return;
    }
    let dir = project(&[
        ("main.fl", "use greet;\nvoid fn main() { intro(); greet::hello(); }\nvoid fn intro() { println(\"main\"); }\n"),
        ("greet.fl", "pub void fn hello() { println(\"hello\"); }\n"),
        ("other.fl", "pub void fn unused() { println(\"u\"); }\n"),
    ]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("compiled: main, greet, std.prelude, std.core, std.heap, std.console, std.mem, std.fmt, std.ptr, std.alloc, std.hash, std.sync, std.fmt.float, std.heap.arc, std.time;"), "{out}");
    assert_eq!(run(&dir).1, "main\nhello\n");

    // Nothing changed: nothing is compiled again.
    assert!(build(&dir).1.contains("compiled: -; up to date: main, greet, std.prelude, std.core, std.heap, std.console, std.mem, std.fmt, std.ptr, std.alloc, std.hash, std.sync, std.fmt.float, std.heap.arc, std.time"));

    // Only the body of `greet` changed: only `greet` is compiled again.
    std::fs::write(dir.join("greet.fl"), "pub void fn hello() { println(\"hi\"); }\n").unwrap();
    assert!(build(&dir).1.contains("compiled: greet; up to date: main, std.prelude, std.core, std.heap, std.console, std.mem, std.fmt, std.ptr, std.alloc, std.hash, std.sync, std.fmt.float, std.heap.arc, std.time"));
    assert_eq!(run(&dir).1, "main\nhi\n");

    // The interface of `greet` changed: `main`, which uses it, is compiled too.
    std::fs::write(dir.join("greet.fl"), "pub void fn hello() { println(\"hi\"); }\npub void fn bye() { }\n").unwrap();
    assert!(build(&dir).1.contains("compiled: main, greet;"));

    // A missing object file is rebuilt.
    std::fs::remove_file(dir.join("build").join("main.o")).unwrap();
    assert!(build(&dir).1.contains("compiled: main; up to date: greet"));
}

#[test]
fn unsupported_code_is_reported() {
    let dir = project(&[("main.fl", "void fn main() { b := true; s := b ? own String::from(\"a\") : own String::from(\"b\"); }")]);
    let (code, _, err) = build(&dir);
    assert_eq!(code, 1);
    assert!(err.contains("not yet supported by the native compiler"), "{err}");
}

#[test]
fn checker_errors_come_first() {
    let dir = project(&[("main.fl", "void fn main() { println(\"{0}\", y); }")]);
    let (code, _, err) = build(&dir);
    assert_eq!(code, 1);
    assert!(!err.contains("native compiler"), "{err}");
}

/// Numbers, variables, operators, casts, `if`, loops: the native program
/// prints the same and returns the same exit code as `flint run`.
#[test]
fn basics_match_interpreter() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/native.fl")).unwrap();
    let src = src.as_str();
    let dir = project(&[("main.fl", src)]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    let (ncode, nout) = run_native(&dir);
    assert_eq!(nout, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"));
    assert_eq!(ncode, run.status.code().unwrap());
    assert_eq!(ncode, 25);
}

fn run_native(dir: &Path) -> (i32, String) {
    run(dir)
}

#[test]
fn overflow_and_division_by_zero_stop_the_program() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() {\n    mut i8 a = 100;\n    println(\"before\");\n    a = a + a;\n    println(\"{0}\", a);\n}\n")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "before");
    assert!(String::from_utf8_lossy(&out.stderr).contains("integer overflow: the result does not fit into i8 (at ") && String::from_utf8_lossy(&out.stderr).contains("main.fl:4:9)"));

    let dir = project(&[("main.fl", "void fn main() { mut u32 z = 0; println(\"{0}\", 10 / z); }")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("division by zero"));
}

/// Parameters (read and `mut`), return values, recursion, calls between
/// modules: the same output and exit code as `flint run`.
#[test]
fn functions_match_interpreter() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", MAIN_FNS), ("mathx.fl", MATHX)]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (9, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
    assert_eq!(run.status.code(), Some(9));
}

const MAIN_FNS: &str = r#"use mathx;

i64 fn fact(i64 n) {
    if (n <= 1) { return 1; }
    return n * fact(n - 1);
}

void fn bump(mut i32 x, i32 by) {
    x += by;
    x++;
}

void fn twice(mut i32 x) {
    bump(mut x, 1);
    bump(mut x, 1);
}

bool fn isEven(u32 n) { return n % 2 == 0; }

f64 fn avg(f64 a, f64 b) {
    return (a + b) / 2.0;
}

i32 fn main() {
    println("{0}", fact(20));
    mut c := 0;
    bump(mut c, 10);
    println("{0}", c);
    twice(mut c);
    println("{0}", c);
    println("{0}", isEven(7));
    println("{0}", avg(1.0, 2.5));
    println("{0}", mathx::square(12));
    println("{0}", mathx::fib(30));
    return mathx::square(3);
}
"#;

const MATHX: &str = r#"pub i32 fn square(i32 x) { return x * x; }
pub i32 fn fib(i32 n) {
    mut a := 0;
    mut b := 1;
    for (mut i := 0; i < n; i++) {
        t := a + b;
        a = b;
        b = t;
    }
    return a;
}
"#;

/// Structs with methods, tuples, arrays, slices, `$`, `.len`, foreach,
/// borrows and copies: the same output and exit code as `flint run`.
#[test]
fn structs_and_arrays_match_interpreter() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/native_structs.fl")).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (7, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
}

#[test]
fn bad_index_and_slice_stop_the_program() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() { i32[3] a = [1, 2, 3]; mut i := 3; println(\"{0}\", a[i]); }")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("index 3 is out of bounds: the array has 3 elements"));

    let dir = project(&[("main.fl", "void fn main() { i32[4] a = [1, 2, 3, 4]; mut k := 3; s := a[k..1]; println(\"{0}\", s.len); }")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("slice 3..1 starts after its end"));
}

/// Enums with and without data, `match`, casts, `Option`, `Result`, `try`,
/// `or`, `unwrap`: the same output and exit code as `flint run`.
#[test]
fn enums_match_interpreter() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/native_enums.fl")).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (3, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
}

#[test]
fn unwrap_of_none_stops_the_program() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() { Option<i32> x = None; println(\"a\"); println(\"{0}\", x.unwrap()); }")]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "a");
    assert!(String::from_utf8_lossy(&out.stderr).contains("`unwrap()` failed: the value is `None`"));
}

/// Generic functions, structs and impls (also with number parameters),
/// traits with default methods, Comparable/Equatable: same as `flint run`.
#[test]
fn generics_match_interpreter() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/native_generics.fl")).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (6, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
}

/// Pointers, pointer arithmetic and fixed addresses give the same results as the interpreter.
#[test]
fn pointers_match_interpreter() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/native_pointers.fl")).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (3, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
}

/// Builds an example and compares its output and exit code with the interpreter.
fn example_matches(name: &str, code: i32) {
    let src = std::fs::read_to_string(format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    let (c, out, err) = build(&dir);
    assert_eq!(c, 0, "{out}{err}");
    let run = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(dir.join("main.fl")).output().unwrap();
    assert_eq!(run_native(&dir), (code, String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")));
}

/// `string`, `String`, `string::format`, `toString`, `parse`, printing of all kinds of values.
#[test]
fn strings_match_interpreter() {
    if have_clang() {
        example_matches("native_strings.fl", 0);
    }
}

/// `Box`, `List`, `Drop`, values cleaned up at the end of blocks, `try` with `String` errors.
#[test]
fn heap_matches_interpreter() {
    if have_clang() {
        example_matches("native_heap.fl", 0);
        example_matches("native_lists.fl", 0);
    }
}

/// `panic(...)` and a bad `List` index stop the program with a message.
#[test]
fn panic_stops_the_program() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "use std::heap::List;\nvoid fn main() {\n    mut l := own List<i32>::new();\n    l.push(1);\n    println(\"{0}\", l[0]);\n    if (l.len() > 0) {\n        panic(\"bad {0}\", l.len());\n    }\n}\n")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), "1\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("runtime error: panic: bad 1 (at "), "{:?}", out);
    let dir = project(&[("main.fl", "use std::heap::List;\nvoid fn main() {\n    mut l := own List<i32>::new();\n    println(\"{0}\", l.remove(3));\n}\n")]);
    assert_eq!(build(&dir).0, 0);
    let out = Command::new(dir.join("app.exe")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("panic: List::remove: index 3 is out of bounds (length 0)"), "{:?}", out);
}

/// A generic function of a module is made in every module that uses it.
#[test]
fn generic_instances_in_several_modules() {
    if !have_clang() {
        return;
    }
    let dir = project(&[
        ("main.fl", "use util;\nuse other;\nvoid fn main() { println(\"{0}\", util::biggest(3, 9)); println(\"{0}\", other::run()); }\n"),
        ("util.fl", "pub own T fn biggest<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }\n"),
        ("other.fl", "use util;\npub i32 fn run() { return util::biggest(4, 2) + util::biggest(1, 1); }\n"),
    ]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(run_native(&dir), (0, "9\n5\n".to_string()));
}

/// Step 9: `const`, `static`, `static mut`, `const fn`, type aliases, lambdas,
/// heapless types and the other examples of the language.
#[test]
fn globals_and_examples_match_interpreter() {
    if have_clang() {
        example_matches("native_globals.fl", 1);
        for name in ["hello.fl", "functions.fl", "structs.fl", "globals.fl", "heapless.fl", "pointers.fl", "strings.fl", "generics.fl", "enums.fl", "lambdas.fl"] {
            if std::path::Path::new(&format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"))).exists() {
                example_matches(name, 0);
            }
        }
    }
}

/// `--release` builds an optimized program in `build/release` with the same output.
#[test]
fn release_build_works() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "i32 fn sq(i32 x) { return x * x; }\nvoid fn main() { mut i32 s = 0; for (mut i := 0; i < 10; i++) { s += sq(i); } println(\"{0}\", s); }\n")]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg("build").arg(dir.join("main.fl")).arg("--release").arg("-o").arg(dir.join("app.exe"))
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(dir.join("build").join("release").join("main.o").exists());
    assert_eq!(run_native(&dir), (0, "285\n".to_string()));
}

/// In `--release` the small functions of other modules are given to the code that calls them:
/// private items, `static` and `#[trackCaller]` still work, and an edit of the module is seen.
#[test]
fn release_inlines_small_functions_of_other_modules() {
    if !have_clang() {
        return;
    }
    let lib = "static mut i32 hits = 0;\n\
        const i32 BASE = 40;\n\
        i32 fn hidden(i32 x) { return x + BASE; }\n\
        pub i32 fn small(i32 x) { unsafe { hits += 1; } return hidden(x); }\n\
        pub i32 fn count() { unsafe { return hits; } }\n\
        #[trackCaller]\n\
        pub void fn need(bool b) { if (!b) { panic(\"need\"); } }\n";
    let main = "use lib;\n\
        void fn main() {\n\
            println(\"{0} {1} {2}\", lib::small(2), lib::small(3), lib::count());\n\
            lib::need(lib::count() == 0);\n\
        }\n";
    let dir = project(&[("main.fl", main), ("lib.fl", lib)]);
    let (_, out, err) = flint_run(&dir, &["--release"]);
    assert_eq!(out, "42 43 2\n");
    assert!(err.contains("panic: need (at ") && err.contains("main.fl:4:"), "{err}");
    let ir = std::fs::read_to_string(dir.join("build").join("release").join("main.ll")).unwrap();
    assert!(ir.contains("define available_externally "), "{ir}");
    std::fs::write(dir.join("lib.fl"), lib.replace("BASE = 40", "BASE = 50")).unwrap();
    assert_eq!(flint_run(&dir, &["--release"]).1, "52 53 2\n");
}

fn flint_run(dir: &Path, extra: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").args(extra).arg(dir.join("main.fl")).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// `flint run` compiles the program into `build/` and runs it; `--interp` uses the interpreter.
#[test]
fn run_compiles_and_runs() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "i32 fn main() { println(\"hi\"); return 3; }")]);
    assert_eq!(flint_run(&dir, &[]).0, 3);
    assert_eq!(flint_run(&dir, &[]).1, "hi\n");
    let exe = if cfg!(windows) { "main.exe" } else { "main" };
    assert!(dir.join("build").join(exe).exists());
    let (code, out, _) = flint_run(&dir, &["--release"]);
    assert_eq!((code, out.as_str()), (3, "hi\n"));
    assert!(dir.join("build").join("release").join(exe).exists());
    std::fs::remove_dir_all(dir.join("build")).unwrap();
    let (code, out, _) = flint_run(&dir, &["--interp"]);
    assert_eq!((code, out.as_str()), (3, "hi\n"));
    assert!(!dir.join("build").exists());
}

/// What the native compiler cannot do yet runs in the interpreter, with a note.
#[test]
fn run_falls_back_to_the_interpreter() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() { b := true; s := b ? own String::from(\"a\") : own String::from(\"b\"); println(\"{0}\", s); }")]);
    let (code, out, err) = flint_run(&dir, &[]);
    assert_eq!((code, out.as_str()), (0, "a\n"), "{err}");
    assert!(err.contains("runs in the interpreter"), "{err}");
}

/// `extern "C"` functions and structs, linked with `--link file.c` and `-l m`;
/// `String::cText()` / `String::fromC()` for C text.
#[test]
fn c_functions_are_called() {
    if !have_clang() {
        return;
    }
    let c = "#include <stdbool.h>\n#include <stdint.h>\n\
        typedef struct { int32_t x; int32_t y; uint8_t tag; double w; } Pt;\n\
        double area(const Pt *p) { return p->x * p->y * p->w; }\n\
        void grow(Pt *p, int32_t by) { p->x += by; p->y += by; p->tag = 7; }\n\
        bool is_big(int32_t v) { return v > 100; }\n\
        int8_t neg(int8_t v) { return -v; }\n\
        const char *greet(void) { return \"hi from C\"; }\n\
        int64_t count(const char *s) { int64_t n = 0; while (s[n]) n++; return n; }\n";
    let fl = "extern \"C\" struct Pt { i32 x; i32 y; u8 tag; f64 w; }\n\
        extern \"C\" f64 fn area(*const Pt p);\n\
        extern \"C\" void fn grow(*mut Pt p, i32 by);\n\
        extern \"C\" bool fn is_big(i32 v);\n\
        extern \"C\" i8 fn neg(i8 v);\n\
        extern \"C\" *const u8 fn greet();\n\
        extern \"C\" i64 fn count(*const u8 s);\n\
        extern \"C\" f64 fn sqrt(f64 x);\n\
        void fn main() {\n\
            mut p := own Pt { x = 2, y = 3, tag = 0, w = 1.5 };\n\
            mut t := own String::from(\"four\");\n\
            unsafe {\n\
                println(\"{0}\", area(&p));\n\
                grow(&mut p, 10);\n\
                println(\"{0} {1} {2}\", p.x, p.y, p.tag);\n\
                println(\"{0}\", is_big(5));\n\
                println(\"{0}\", is_big(500));\n\
                println(\"{0}\", neg(-100));\n\
                s := own String::fromC(greet());\n\
                println(\"{0}\", s);\n\
                println(\"{0}\", count(t.cText()));\n\
                println(\"{0}\", sqrt(16.0));\n\
            }\n\
        }\n";
    let dir = project(&[("main.fl", fl), ("lib.c", c)]);
    let lib = dir.join("lib.c").to_string_lossy().to_string();
    let mut extra = vec!["--link", lib.as_str()];
    if !cfg!(windows) {
        extra.extend(["-l", "m"]);
    }
    let (code, out, err) = flint_run(&dir, &extra);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "9\n12 13 7\nfalse\ntrue\n100\nhi from C\n4\n4\n");
    // The interpreter cannot call C.
    let (code, _, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 1);
    assert!(err.contains("C functions run only in a native program"), "{err}");
}

/// C functions are called only inside `unsafe`, take values C knows, and are not values.
#[test]
fn c_function_rules() {
    let check = |src: &str| {
        let dir = project(&[("main.fl", src)]);
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    let e = check("extern \"C\" i32 fn abs(i32 x);\nvoid fn main() { println(\"{0}\", abs(-1)); }");
    assert!(e.contains("can be called only inside `unsafe"), "{e}");
    let e = check("extern \"C\" i32 fn abs(i32 x);\nvoid fn main() { f := abs; }");
    assert!(e.contains("can only be called"), "{e}");
    let e = check("struct P { i32 x; }\nextern \"C\" void fn f(mut i32 x, P p, string s);\nvoid fn main() { }");
    assert!(e.contains("by value"), "{e}");
    assert!(e.contains("C does not know the type `P`"), "{e}");
    assert!(e.contains("C does not know the type `string`"), "{e}");
    let e = check("extern \"C\" struct S { string name; }\nvoid fn main() { }");
    assert!(e.contains("which C does not know"), "{e}");
    let e = check("extern \"Rust\" void fn f();\nvoid fn main() { }");
    assert!(e.contains("only `extern \"C\"`"), "{e}");
    let e = check("void fn main() { mut s := own String::from(\"a\"); t := own String::fromC(s.cText()); }");
    assert!(e.contains("only inside `unsafe"), "{e}");
}

/// Code that every module may contain (`linkonce_odr`: helpers like
/// `#drop.String`, instances of generic code) is in a COMDAT group, so the
/// Windows linker keeps one copy instead of reporting duplicate symbols.
#[test]
fn shared_code_is_in_comdat_groups() {
    if !have_clang() {
        return;
    }
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/generics.fl")).unwrap();
    let dir = project(&[("main.fl", src.as_str())]);
    assert_eq!(build(&dir).0, 0);
    let mut seen = 0;
    for m in ["main.ll", "std.heap.ll"] {
        let ir = std::fs::read_to_string(dir.join("build").join(m)).unwrap();
        for line in ir.lines().filter(|l| l.starts_with("define linkonce_odr ")) {
            seen += 1;
            assert!(line.ends_with(" comdat {") || line.contains(" comdat personality "), "{line}");
            let sym = &line[line.find("@\"").unwrap() + 1..];
            let sym = &sym[..sym[1..].find('"').unwrap() + 2];
            assert!(ir.contains(&format!("${sym} = comdat any")), "{sym}");
        }
    }
    assert!(seen > 0);
}

/// `use c "file.h";`: clang reads the header, Flint makes a module of it
/// (functions, structs, enums, `#define` constants), cached in `build/c/`.
#[test]
fn c_headers_are_imported() {
    if !have_clang() {
        return;
    }
    let ex = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/c_import");
    let read = |f: &str| std::fs::read_to_string(format!("{ex}/{f}")).unwrap();
    let (main, h, c) = (read("main.fl"), read("shapes.h"), read("shapes.c"));
    // The C runtime of Windows (UCRT) has `printf` only inline in `stdio.h`; like Rust's `libc`
    // crate, the program asks for the real functions through the project file.
    let toml = if cfg!(windows) { "[c]\ndefines = [\"_NO_CRT_STDIO_INLINE\"]\nlibs = [\"legacy_stdio_definitions\"]\n" } else { "" };
    let dir = project(&[("main.fl", main.as_str()), ("shapes.h", h.as_str()), ("shapes.c", c.as_str()), ("flint.toml", toml)]);
    let lib = dir.join("shapes.c").to_string_lossy().to_string();
    let mut extra = vec!["--link", lib.as_str()];
    if !cfg!(windows) {
        extra.extend(["-l", "m"]);
    }
    let (code, out, err) = flint_run(&dir, &extra);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "shapes 1.0, at most 16 shapes\narea 8.142, square root 2.853\ncanvas with 2 shapes\nprintf from C: 2 shapes, 8.1\ntrue\n");
    // The module is cached: a second check does not write it again.
    let gen = dir.join("build").join("c").join("shapes.fl");
    let text = std::fs::read_to_string(&gen).unwrap();
    assert!(text.contains("pub extern \"C\" struct canvas { }"), "{text}");
    assert!(text.contains("pub const i32 SHAPES_FLAG_BIG = 4;"), "{text}");
    let time = std::fs::metadata(&gen).unwrap().modified().unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
    assert!(check.status.success());
    assert_eq!(std::fs::metadata(&gen).unwrap().modified().unwrap(), time);
    // A function that was not imported says why.
    let dir = project(&[("main.fl", "use c \"shapes.h\";\nvoid fn main() { unsafe { shapes::shapes_unit(); } }\n"), ("shapes.h", h.as_str())]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("`shapes_unit` of the C header was not imported"), "{err}");
    assert!(err.contains("struct or a union by value"), "{err}");
    // A header that does not exist.
    let dir = project(&[("main.fl", "use c \"nothere.h\";\nvoid fn main() { }\n")]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("clang could not read the header"), "{err}");
}

/// Unions of a header: also inside structs (`Event_data`) and without a name (`anon1`).
#[test]
fn unions_of_c_headers() {
    if !have_clang() {
        return;
    }
    let header = r#"
typedef union { int i; float f; unsigned char bytes[4]; } Number;
struct Point { int x; int y; };
typedef struct Event {
  int kind;
  union { struct Point pos; int key; double wheel; struct { short a, b; } pair; } data;
  union { int raw; float real; };
  struct Named { int q; } named;
  union { int m; } many[3];
} Event;
typedef union Any { Event e; struct Point *p; Number n; } Any;
union Fwd;
union BF { int a:3; int b; };
void ev_fill(Event *e, Number *n);
Number ev_byval(void);
int fwd(union Fwd *f);
int ev_size(void);
int any_size(void);
"#;
    let code = r#"
#include "ev.h"
void ev_fill(Event *e, Number *n) { e->kind = 7; e->data.pos.x = 3; e->data.pos.y = 4; e->real = 1.5f; e->named.q = 9; e->many[2].m = 8; n->f = 1.0f;
 }
int ev_size(void) { return sizeof(Event); }
int any_size(void) { return sizeof(Any); }
Number ev_byval(void){Number n; n.i=1; return n;}
int fwd(union Fwd *f) { return f == 0; }
"#;
    let main = r#"
use c "ev.h";
use std::ptr;
use std::mem::MaybeUninit;
void fn main() {
    mut slot := own MaybeUninit<ev::Event>::uninit();
    mut n := own ev::Number { i = 0 };
    unsafe {
        ev::ev_fill(slot.mutPtr(), &mut n);
        e := slot.assumeInitRef();
        println("{0} {1} {2} {3} {4} {5}", e.kind, e.data.pos.x, e.data.pos.y, e.anon1.real, e.named.q, e.many[2].m);
        println("{0} {1} {2}", n.i, n.f, n.bytes[3]);
        println("{0} {1} {2}", e.data.key, e.data.pair.a, e.data.pair.b);
        println("{0}", ev::fwd(ptr::nullMut()));
    }
    d := own ev::Event_data { key = 5 };
    unsafe { println("{0}", d.key); }
    unsafe { p := slot.mutPtr(); println("{0}", (usize)(p + 1) - (usize)p == (usize)ev::ev_size()); mut a := own ev::Any { p = ptr::nullMut() }; q := &raw mut a; println("{0}", (usize)(q + 1) - (usize)q == (usize)ev::any_size()); }
}
"#;
    let dir = project(&[("main.fl", main), ("ev.h", header), ("ev.c", code)]);
    let lib = dir.join("ev.c").to_string_lossy().to_string();
    let (code, out, err) = flint_run(&dir, &["--link", &lib]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "7 3 4 1.5 9 8\n1065353216 1 63\n3 3 0\n1\n5\ntrue\ntrue\n");
    let text = std::fs::read_to_string(dir.join("build").join("c").join("ev.fl")).unwrap();
    assert!(text.contains("pub extern \"C\" union Event_data {"), "{text}");
    assert!(text.contains("pub extern \"C\" struct BF { } // fields not usable"), "{text}");
    assert!(text.contains("skipped: ev_byval: it takes or returns a struct or a union by value"), "{text}");
}

/// The size of a union is known on every target: a pointer has 4 bytes on a 32-bit one.
#[test]
fn unions_on_a_32_bit_target() {
    let riscv = Command::new("clang").args(["--print-targets"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains("riscv32")).unwrap_or(false);
    if !riscv {
        return;
    }
    let dir = project(&[(
        "main.fl",
        "#![noStd]\n#![noMain]\nunion U { *mut i32 p; i32 n; }\nunion W { u8[5] b; u16 c; }\nstruct A { U u; W w; u64 d; }\n\
         static mut A G = A { u = U { n = 1 }, w = W { c = 2 }, d = 3 };\n#[panicHandler] void fn onPanic(PanicInfo info) { while (true) { } }\n\
         #[unsafe(export)] pub extern \"C\" void fn start() { unsafe { g := &raw mut G; (*g).u.n = 5; } }\n",
    )]);
    // (linking needs a linker script, which this project does not have)
    let _ = Command::new(env!("CARGO_BIN_EXE_flint")).args(["build", "main.fl", "--target", "riscv32-unknown-none-elf"]).current_dir(&dir).output().unwrap();
    fn find(dir: &Path) -> Option<String> {
        std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
            let p = e.path();
            if p.is_dir() { find(&p) } else { std::fs::read_to_string(&p).ok().filter(|t| p.extension().is_some_and(|x| x == "ll") && t.contains("@\"fl.G\" =") && !t.contains("@\"fl.G\" = external")) }
        })
    }
    let ll = find(&dir.join("build")).expect("the module was compiled");
    assert!(ll.contains("@\"fl.G\" = global { { [0 x ptr], [0 x i32], i32, [0 x i8] }, { [0 x [5 x i8]], [0 x i16], i16, [4 x i8] }, i64 }"), "{ll}");
}

/// `...` in C functions (`printf`), `ptr::null()` / `ptr::nullMut()` and `p.isNull()`.
#[test]
fn variadic_c_functions_and_null_pointers() {
    let src = "use std::ptr;\n\
        extern \"C\" i32 fn printf(*const u8 fmt, ...);\n\
        extern \"C\" i32 fn fflush(*mut void stream);\n\
        void fn main() {\n\
            mut f := own String::from(\"%d %u %.2f %s %lld\\n\");\n\
            mut w := own String::from(\"text\");\n\
            i8 small = -3;\n\
            f32 h = 1.5;\n\
            i64 big = 123456789012;\n\
            *mut u8 q = ptr::nullMut();\n\
            println(\"{0}\", q.isNull());\n\
            mut i32 x = 1;\n\
            println(\"{0}\", (&raw const x).isNull() || !ptr::null<i32>().isNull());\n\
            unsafe {\n\
                printf(f.cText(), small, (u8)200, h, w.cText(), big);\n\
                fflush(ptr::nullMut());\n\
            }\n\
        }\n";
    let dir = project(&[("main.fl", src)]);
    if have_clang() {
        let (code, out, err) = flint_run(&dir, &[]);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out, "true\nfalse\n-3 200 1.50 text 123456789012\n");
    }
    // The interpreter knows null pointers too (but cannot call C).
    let (_, out, _) = flint_run(&dir, &["--interp"]);
    assert_eq!(out, "true\nfalse\n");
    // `...` takes only values C knows.
    let dir = project(&[("main.fl", "extern \"C\" i32 fn printf(*const u8 fmt, ...);\nvoid fn main() { mut f := own String::from(\"%s\"); unsafe { printf(f.cText(), \"text\"); } }\n")]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot be given to a C function's `...`"), "{err}");
    assert!(err.contains("cText()"), "{err}");
}

/// `flint.toml`: the main file, C header folders and libraries, so that
/// `flint run` needs no file name and no flags (also from a folder below).
#[test]
fn project_file_gives_main_and_libraries() {
    let ex = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/c_import");
    let read = |f: &str| std::fs::read_to_string(format!("{ex}/{f}")).unwrap();
    let (main, h, c) = (read("main.fl"), read("shapes.h"), read("shapes.c").replace("#include \"shapes.h\"", "#include \"../inc/shapes.h\""));
    let libs = if cfg!(windows) { "defines = [\"_NO_CRT_STDIO_INLINE\"]\nlibs = [\"legacy_stdio_definitions\"]" } else { "libs = [\"m\"]" };
    let toml = format!("# demo\n[project]\nname = \"demo\"\nmain = \"src/main.fl\"\n\n[c]\ninclude = [\"inc\"]\nlink = [\n  \"lib/shapes.c\",  # the library\n]\n{libs}\n");
    let dir = project(&[("flint.toml", toml.as_str())]);
    for (f, text) in [("src/main.fl", main.as_str()), ("inc/shapes.h", h.as_str()), ("lib/shapes.c", c.as_str())] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), text).unwrap();
    }
    let flint = |args: &[&str], cwd: &Path| Command::new(env!("CARGO_BIN_EXE_flint")).args(args).current_dir(cwd).output().unwrap();
    // `check` of the main file finds the headers through flint.toml.
    if have_clang() {
        let out = flint(&["check", "src/main.fl"], &dir);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = flint(&["run"], &dir.join("lib"));
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n").starts_with("shapes 1.0, at most 16 shapes\n"));
        let out = flint(&["build"], &dir);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(dir.join("src").join(if cfg!(windows) { "demo.exe" } else { "demo" }).exists());
    }
    // Mistakes in the file are reported with their line.
    std::fs::write(dir.join("flint.toml"), "[project]\nmain = \"src/main.fl\"\nnmae = \"x\"\n").unwrap();
    let out = flint(&["run"], &dir);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("line 3: unknown key `nmae` in [project]"));
    // Without flint.toml, `flint run` needs a file.
    let empty = project(&[]);
    let out = flint(&["run"], &empty);
    assert!(String::from_utf8_lossy(&out.stderr).contains("name the main file"));
}

/// `[windows] console = false`: a Windows program without a console window (the
/// subsystem in the header of the `.exe`); other systems ignore it.
#[test]
fn windows_program_without_a_console() {
    let main = ("main.fl", "void fn main() { println(\"hi\"); }\n");
    let dir = project(&[main, ("flint.toml", "[windows]\nconsole = \"no\"\n")]);
    let flint = |arg: &str| Command::new(env!("CARGO_BIN_EXE_flint")).arg(arg).current_dir(&dir).output().unwrap();
    let error = |toml: &str| {
        std::fs::write(dir.join("flint.toml"), toml).unwrap();
        let out = flint("run");
        assert_eq!(out.status.code(), Some(2));
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    assert!(error("[windows]\nconsole = \"no\"\n").contains("line 2: `console` must be `true` or `false`"));
    assert!(error("[windows]\nkonsole = false\n").contains("line 2: unknown key `konsole` in [windows] (known: console, icon)"));
    if !have_clang() {
        return;
    }
    for (toml, subsystem) in [("", 3), ("[windows]\nconsole = true\n", 3), ("[windows]\nconsole = false\n", 2)] {
        std::fs::write(dir.join("flint.toml"), format!("[project]\nname = \"app\"\n{toml}")).unwrap();
        let out = flint("build");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        if cfg!(windows) {
            let exe = std::fs::read(dir.join("app.exe")).unwrap();
            let pe = u32::from_le_bytes(exe[0x3c..0x40].try_into().unwrap()) as usize;
            assert_eq!(exe[pe + 24 + 68], subsystem);
        }
        // `flint run` keeps the console, so what the program prints is seen.
        assert_eq!(String::from_utf8_lossy(&flint("run").stdout).trim(), "hi");
    }
}

/// `[windows] icon = "app.ico"`: the icon goes into the `.exe`; other systems ignore it.
#[test]
fn windows_program_with_an_icon() {
    // One picture; its bytes are not looked at.
    let picture = b"the bytes of the picture";
    let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
    ico.extend((picture.len() as u32).to_le_bytes());
    ico.extend(22u32.to_le_bytes());
    ico.extend(picture);
    let toml = |icon: &str| format!("[project]\nname = \"app\"\n[windows]\nicon = {icon}\n");
    let dir = project(&[("main.fl", "void fn main() { println(\"hi\"); }\n"), ("flint.toml", &toml("3"))]);
    std::fs::write(dir.join("app.ico"), &ico).unwrap();
    std::fs::write(dir.join("cut.ico"), &ico[..30]).unwrap();
    let flint = |arg: &str| Command::new(env!("CARGO_BIN_EXE_flint")).arg(arg).current_dir(&dir).output().unwrap();
    assert!(String::from_utf8_lossy(&flint("build").stderr).contains("line 4: `icon` must be a text in quotes"));
    if !have_clang() {
        return;
    }
    std::fs::write(dir.join("flint.toml"), toml("\"app.ico\"")).unwrap();
    let out = flint("build");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    if cfg!(windows) {
        let exe = std::fs::read(dir.join("app.exe")).unwrap();
        assert!(exe.windows(picture.len()).any(|w| w == picture));
        for (file, wanted) in [("main.fl", "it is not an `.ico` file"), ("cut.ico", "the file is damaged: picture 1 of 1"), ("none.ico", "cannot use the icon")] {
            std::fs::write(dir.join("flint.toml"), toml(&format!("\"{file}\""))).unwrap();
            let out = flint("build");
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains(wanted), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }
    // `flint run` does not need the icon.
    assert_eq!(String::from_utf8_lossy(&flint("run").stdout).trim(), "hi");
}

#[test]
fn pointer_casts_read_memory_as_another_type() {
    if !have_clang() {
        return;
    }
    let dir = project(&[(
        "main.fl",
        r#"
i32 fn main() {
    mut u32 x = 0x01020304;
    *const u32 p = &x;
    *const u8 b = (*const u8)p;
    unsafe { println("{0}", *b); println("{0}", *(b + 3)); }
    println("{0}", (usize)p != 0);
    println("{0}", (usize)(b + 1) - (usize)b);
    w := (*mut u8)&mut x;
    unsafe {
        *mut u32 m = (*mut u32)w;
        *m = 7;
    }
    println("{0}", x);
    v := (*mut void)&mut x;
    unsafe { println("{0}", *(*const u32)v); }
    return 0;
}
"#,
    )]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(run_native(&dir), (0, "4\n1\ntrue\n1\n7\n7\n".to_string()));
}

/// `extern "C" T fn name(...) { ... }`: a Flint function that C calls (a callback),
/// the type `extern "C" T fn(...)` of such functions, small integers and `bool`
/// passed the C way.
#[test]
fn c_calls_flint_functions() {
    if !have_clang() {
        return;
    }
    let c = "#include <stdbool.h>\n#include <stdint.h>\n\
        int32_t apply(int32_t (*f)(int32_t), int32_t x) { return f(x); }\n\
        int32_t count_small(bool (*f)(uint8_t, int8_t)) { int32_t n = 0; for (int i = 0; i < 300; i += 50) if (f((uint8_t)i, (int8_t)-i)) n++; return n; }\n";
    let fl = "extern \"C\" i32 fn apply(extern \"C\" i32 fn(i32) f, i32 x);\n\
        extern \"C\" i32 fn count_small(extern \"C\" bool fn(u8, i8) f);\n\
        extern \"C\" void fn qsort(*mut void base, u64 n, u64 size, extern \"C\" i32 fn(*const void, *const void) cmp);\n\
        extern \"C\" i32 fn twice(i32 x) { return x * 2; }\n\
        extern \"C\" bool fn small(u8 v, i8 w) { return v < 120 && w > -120; }\n\
        extern \"C\" i32 fn byValue(*const void a, *const void b) {\n\
            unsafe { x := *(*const i32)a; y := *(*const i32)b; return x < y ? -1 : (x > y ? 1 : 0); }\n\
        }\n\
        bool fn ask(extern \"C\" bool fn(u8, i8) f, u8 v) { return f(v, 0); }\n\
        void fn main() {\n\
            mut i32[5] a = [5, 3, 9, 1, 7];\n\
            unsafe {\n\
                println(\"{0}\", apply(twice, 21));\n\
                println(\"{0}\", count_small(small));\n\
                qsort((*mut void)&mut a, 5, 4, byValue);\n\
            }\n\
            println(\"{0}\", a);\n\
            f := small;\n\
            println(\"{0} {1} {2}\", f(200, 0), ask(small, 3), twice(4));\n\
        }\n";
    let dir = project(&[("main.fl", fl), ("lib.c", c)]);
    let lib = dir.join("lib.c").to_string_lossy().to_string();
    let (code, out, err) = flint_run(&dir, &["--link", lib.as_str()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "42\n3\n[1, 3, 5, 7, 9]\nfalse true 8\n");
    let ll = std::fs::read_to_string(dir.join("build").join("main.ll")).unwrap();
    assert!(ll.contains("define zeroext i1 @\"fl.small\"(i8 zeroext %a.v, i8 signext %a.w)"), "{ll}");
}

/// What C cannot call is reported.
#[test]
fn c_callback_errors() {
    let dir = project(&[("main.fl", "i32 fn plain(i32 x) { return x; }\n\
        extern \"C\" i32 fn byRef(mut i32 x) { return x; }\n\
        extern \"C\" i32 fn text(string s) { return 1; }\n\
        void fn main() {\n\
            extern \"C\" i32 fn(i32) f = plain;\n\
            extern \"C\" i32 fn(i32) g = i32 fn(i32 x) => x;\n\
        }\n")]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("a C function takes its arguments by value"), "{err}");
    assert!(err.contains("C does not know the type `string`"), "{err}");
    assert_eq!(err.matches("C calls only functions declared `extern \"C\"`").count(), 2, "{err}");
    let dir = project(&[("main.fl", "extern \"C\" i32 fn more(i32 x, ...) { return x; }\nvoid fn main() { }\n")]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("a Flint function cannot take `...`"), "{err}");
}

/// `export extern "C"`: C finds the function under its plain name (like Rust's
/// `#[no_mangle]`), also from another module; Flint still calls it normally.
#[test]
fn exported_functions_have_c_names() {
    if !have_clang() {
        return;
    }
    let c = "#include <stdint.h>\n\
        void app_tick(int32_t n);\n\
        int32_t app_add(int32_t a, int32_t b);\n\
        int32_t last = 0;\n\
        void host_log(int32_t n) { last = n; }\n\
        int32_t run_host(void) { app_tick(21); return app_add(last, 3); }\n";
    let fl = "use dev;\n\
        extern \"C\" i32 fn run_host();\n\
        #[unsafe(export)] extern \"C\" i32 fn app_add(i32 a, i32 b) { return a + b; }\n\
        void fn main() {\n\
            unsafe { println(\"{0}\", run_host()); }\n\
            println(\"{0}\", app_add(1, 2));\n\
            dev::app_tick(1);\n\
        }\n";
    let dev = "extern \"C\" void fn host_log(i32 n);\n\
        #[unsafe(export)] pub extern \"C\" void fn app_tick(i32 n) { unsafe { host_log(n * 2); } }\n";
    let dir = project(&[("main.fl", fl), ("dev.fl", dev), ("lib.c", c)]);
    let lib = dir.join("lib.c").to_string_lossy().to_string();
    let (code, out, err) = flint_run(&dir, &["--link", lib.as_str()]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "45\n3\n");
    let ll = std::fs::read_to_string(dir.join("build").join("dev.ll")).unwrap();
    assert!(ll.contains("@\"app_tick\" = alias void (i32), ptr @\"fl.dev::app_tick\""), "{ll}");
}

/// Exported C names must be unique, `main` is taken, and only a function with
/// a body can be exported.
#[test]
fn export_errors() {
    let dir = project(&[
        ("main.fl", "use m;\n#[unsafe(export)] extern \"C\" void fn init() { }\n#[unsafe(export)] extern \"C\" i32 fn main() { return 0; }\n"),
        ("m.fl", "#[unsafe(export)] pub extern \"C\" void fn init() { }\n"),
    ]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("the C name `init` is already exported by `m::init`"), "{err}");
    assert!(err.contains("`main` cannot be exported"), "{err}");
    let dir = project(&[("main.fl", "#[unsafe(export)] extern \"C\" void fn ext();\nvoid fn main() { }\n")]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("only a function with a body can be exported"), "{err}");
}

/// `#[unsafe(section(".x"))]` on functions and statics; statics with values known
/// as data go into the program image (no code runs to set them).
#[test]
fn sections_and_static_data() {
    if !have_clang() {
        return;
    }
    let fl = "extern \"C\" struct Desc { u32 magic; i32 ver; u8[4] name; bool on; f32 k; }\n\
        const u32 MAGIC = 0xABCD5432;\n\
        #[unsafe(section(\".rodata_desc\"))] #[unsafe(export)]\n\
        static Desc app_desc = Desc { magic = MAGIC, ver = -2, name = [70, 76, 0, 0], on = true, k = 1.5 };\n\
        static mut u8[16] heap = [0; 16];\n\
        static (i32, f64) PAIR = (3, -0.25);\n\
        #[unsafe(section(\".text.fast\"))]\n\
        i32 fn fast(i32 x) { return x + 1; }\n\
        void fn main() {\n\
            println(\"{0}\", fast(app_desc.ver));\n\
            println(\"{0}\", PAIR.1);\n\
            unsafe { heap[0] = 7; println(\"{0}\", heap[0]); }\n\
        }\n";
    let dir = project(&[("main.fl", fl)]);
    let (code, out, err) = flint_run(&dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "-1\n-0.25\n7\n");
    let ll = std::fs::read_to_string(dir.join("build").join("main.ll")).unwrap();
    assert!(ll.contains("@\"fl.app_desc\" = global { i32, i32, [4 x i8], i1, float } { i32 -1412606926, i32 -2, [4 x i8] [i8 70, i8 76, i8 0, i8 0], i1 true, float 0x3FF8000000000000 }, section \".rodata_desc\""), "{ll}");
    assert!(ll.contains("@\"app_desc\" = alias"), "{ll}");
    assert!(ll.contains("@\"fl.heap\" = global [16 x i8] zeroinitializer"), "{ll}");
    assert!(ll.contains("define i32 @\"fl.fast\"(i32 %a.x) section \".text.fast\" {"), "{ll}");
    assert!(!ll.contains("store { i32, double }"), "PAIR must be data, not set by code: {ll}");
}

/// Attributes that do not fit are reported.
#[test]
fn attribute_errors() {
    let dir = project(&[("main.fl", "#[export] extern \"C\" void fn a() { }\n\
        #[unsafe(inline)] void fn b() { }\n\
        #[unsafe(section(\".x\"))] const i32 C = 1;\n\
        #[unsafe(export)] void fn d() { }\n\
        #[unsafe(section)] void fn e() { }\n\
        #[unsafe(export)] struct S { i32 x; }\n\
        void fn main() { }\n")]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("`export` must be written `#[unsafe(export)]`"), "{err}");
    assert!(err.contains("unknown attribute `inline`"), "{err}");
    assert!(err.contains("cannot be used on a `const`"), "{err}");
    assert!(err.contains("C can call only `extern \"C\"` functions"), "{err}");
    assert!(err.contains("write the section name"), "{err}");
    assert!(err.contains("can be written only before a function or a `static`"), "{err}");
}

/// `asm(...)` inside functions (Rust's `asm!`) and outside them (`global_asm!`).
#[test]
fn inline_and_global_asm() {
    if !have_clang() || !cfg!(target_arch = "x86_64") {
        return;
    }
    let fl = "asm(\".globl flint_asm_seven\", \"flint_asm_seven:\", \"  mov $7, %eax\", \"  ret\");\n\
        extern \"C\" i32 fn flint_asm_seven();\n\
        struct P { i64 v; }\n\
        i64 fn add(i64 a, i64 b) {\n\
            i64 r;\n\
            unsafe { asm(\"mov {1}, {0}\", \"add {2}, {0}\", out(reg) r, in(reg) a, in(reg) b); }\n\
            return r;\n\
        }\n\
        void fn main() {\n\
            println(\"{0}\", add(40, 2));\n\
            mut i64 x = 5;\n\
            mut P p = own P { v = 0 };\n\
            unsafe {\n\
                asm(\"add ${0}, {1}\", const 10, inout(reg) x);\n\
                asm(\"lea 3({1}), {0}\", lateout(reg) p.v, in(reg) x);\n\
                asm(\"nop\");\n\
                println(\"{0}\", flint_asm_seven());\n\
            }\n\
            println(\"{0} {1}\", x, p.v);\n\
        }\n";
    let dir = project(&[("main.fl", fl)]);
    let (code, out, err) = flint_run(&dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "42\n7\n15 18\n");
    let ll = std::fs::read_to_string(dir.join("build").join("main.ll")).unwrap();
    assert!(ll.contains("call i64 asm sideeffect \"mov ${1}, ${0}\\0Aadd ${2}, ${0}\", \"=&r,r,r,~{memory}\""), "{ll}");
    assert!(ll.contains("asm sideeffect \"add $$10, ${0}\", \"=r,0,~{memory}\""), "{ll}");
    assert!(ll.contains("module asm \"flint_asm_seven:\""), "{ll}");
}

/// Mistakes in `asm` are reported; the interpreter does not run it.
#[test]
fn asm_errors() {
    let dir = project(&[("main.fl", "struct S { i32 x; }\n\
        asm(\"{0}\");\n\
        void fn main() {\n\
            i32 a = 1;\n\
            i32 r;\n\
            S s = own S { x = 1 };\n\
            asm(\"nop\");\n\
            unsafe {\n\
                asm(\"mov {0}, {1}\", out(reg) r);\n\
                asm(\"nop\", in(reg) a);\n\
                asm(\"mov {0}\", in(reg) s);\n\
                asm(\"{x}\", in(reg) a);\n\
            }\n\
        }\n")]);
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("`asm` outside a function has no operands"), "{err}");
    assert!(err.contains("`asm` is only allowed inside `unsafe"), "{err}");
    assert!(err.contains("there is no operand 1"), "{err}");
    assert!(err.contains("operand 0 is not used in the assembler text"), "{err}");
    assert!(err.contains("a register holds a number or a pointer"), "{err}");
    assert!(err.contains("`{x}` is not an operand"), "{err}");
    let dir = project(&[("main.fl", "void fn main() { unsafe { asm(\"nop\"); } }\n")]);
    let (code, _, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 1);
    assert!(err.contains("`asm` runs only in a native program"), "{err}");
}

/// A `#![noStd]` `#![noMain]` program without the C library: its own `_start` in
/// `asm`, statics as data, and a panic (index out of bounds) reaching the
/// `#[panicHandler]` with the line and column (Linux x86-64 with lld only).
#[test]
fn no_std_program_runs_bare() {
    if !have_clang() || !cfg!(all(target_os = "linux", target_arch = "x86_64")) || Command::new("ld.lld").arg("--version").output().is_err() {
        return;
    }
    let fl = "#![noStd]\n#![noMain]\n\
        asm(\".globl _start\", \"_start:\", \"  call app_main\", \"  ud2\");\n\
        #[panicHandler]\n\
        void fn onPanic(PanicInfo info) {\n\
            u64 code = (u64)info.line * 10 + (u64)info.column % 10;\n\
            unsafe { asm(\"syscall\", in(\"rax\") 60, in(\"rdi\") code); }\n\
            while (true) { }\n\
        }\n\
        static u32[3] DATA = [10, 20, 30];\n\
        #[unsafe(export)]\n\
        extern \"C\" void fn app_main() {\n\
            mut usize i = 0;\n\
            mut u32 sum = 0;\n\
            while (true) {\n\
                sum = sum + DATA[i];\n\
                i = i + 1;\n\
            }\n\
        }\n";
    let dir = project(&[("main.fl", fl)]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").arg(dir.join("main.fl")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let elf = dir.join("main.elf");
    let code = Command::new(&elf).status().unwrap().code();
    // line 16, column 18 (the index of `DATA[i]`) -> 16 * 10 + 8
    assert_eq!(code, Some(168));
    let (code, _, err) = flint_run(&dir, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("runs on its chip"), "{err}");
}

/// What a `#![noStd]` program cannot do is reported.
#[test]
fn no_std_errors() {
    let dir = project(&[
        ("main.fl", "#![noStd]\nuse lib;\nuse std::heap::Box;\nvoid fn main() { println(\"x\"); }\n"),
        ("lib.fl", "pub i32 fn one() { return 1; }\n"),
    ]);
    let (code, _, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 1);
    assert!(err.contains("`lib` needs the standard library (it is not marked `#![noStd]`)"), "{err}");
    assert!(err.contains("a `#![noStd]` program has no heap"), "{err}");
    let dir = project(&[("main.fl", "#![noStd]\nvoid fn main() { println(\"x\"); }\n")]);
    let (_, _, err) = flint_run(&dir, &["--interp"]);
    assert!(err.contains("needs a panic handler"), "{err}");
    assert!(err.contains("needs `#![noMain]`"), "{err}");
    assert!(err.contains("cannot `println`"), "{err}");
    let dir = project(&[("main.fl", "#![noStd]\n#![noMain]\n#[panicHandler] void fn p(PanicInfo info) { return; }\n#[panicHandler] void fn q(i32 x) { while (true) { } }\n")]);
    let (_, _, err) = flint_run(&dir, &["--interp"]);
    assert!(err.contains("must never return"), "{err}");
    assert!(err.contains("written `void fn name(PanicInfo info)`"), "{err}");
    assert!(err.contains("already has a panic handler"), "{err}");
    let dir = project(&[("main.fl", "#![fast]\nvoid fn main() { }\n")]);
    let (_, _, err) = flint_run(&dir, &["--interp"]);
    assert!(err.contains("unknown attribute `fast`"), "{err}");
    let dir = project(&[("main.fl", "#[panicHandler] void fn p(PanicInfo info) { while (true) { } }\nvoid fn main() { }\n")]);
    let (_, _, err) = flint_run(&dir, &["--interp"]);
    assert!(err.contains("only for `#![noStd]` programs"), "{err}");
}

/// `p.readVolatile()` / `p.writeVolatile(v)`: volatile loads and stores (registers),
/// the same in the interpreter.
#[test]
fn volatile_access() {
    let fl = "void fn main() {\n\
        mut u32 reg = 5;\n\
        *mut u32 p = &mut reg;\n\
        unsafe {\n\
            p.writeVolatile(p.readVolatile() + 37);\n\
            println(\"{0}\", p.readVolatile());\n\
        }\n\
    }\n";
    let dir = project(&[("main.fl", fl)]);
    let (code, out, err) = flint_run(&dir, &["--interp"]);
    assert_eq!((code, out.as_str()), (0, "42\n"), "{err}");
    if have_clang() {
        let (code, out, err) = flint_run(&dir, &[]);
        assert_eq!((code, out.as_str()), (0, "42\n"), "{err}");
        let ll = std::fs::read_to_string(dir.join("build").join("main.ll")).unwrap();
        assert!(ll.contains("store volatile i32") && ll.contains("load volatile i32"), "{ll}");
    }
    let dir = project(&[("main.fl", "struct S { i32 x; }\nvoid fn main() {\n u32 r = 1;\n *const u32 q = &r;\n q.writeVolatile(2);\n S s = own S { x = 1 };\n unsafe { (&raw const s).readVolatile(); }\n}\n")]);
    let (code, _, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 1);
    assert!(err.contains("only allowed inside `unsafe"), "{err}");
    assert!(err.contains("needs a pointer through which data may be written"), "{err}");
    assert!(err.contains("reads or writes one number, `bool` or pointer"), "{err}");
}

/// The runtime's threads (`flint_thread_spawn` / `flint_thread_join`, pthreads or
/// Win32), called from Flint with an `extern "C"` start function.
#[test]
fn runtime_threads() {
    if !have_clang() {
        return;
    }
    let fl = "use std::sync::Atomic;\n\
        extern \"C\" u64 fn flint_thread_spawn(extern \"C\" void fn(*mut void) f, *mut void arg);\n\
        extern \"C\" void fn flint_thread_join(u64 handle);\n\
        extern \"C\" void fn flint_thread_yield();\n\
        static Atomic<i32> HITS = own Atomic::new(0);\n\
        extern \"C\" void fn work(*mut void arg) {\n\
            for (mut i := 0; i < 100000; i++) { HITS += 1; }\n\
            unsafe { flint_thread_yield(); p := (*mut i32)arg; *p = *p * 10; }\n\
            println(\"{0:F2}\", 0.5);\n\
        }\n\
        void fn main() {\n\
            mut i32[4] slots = [1, 2, 3, 4];\n\
            mut u64[4] hs = [0; 4];\n\
            unsafe {\n\
                for (mut i := 0; i < 4; i++) { hs[i] = flint_thread_spawn(work, (*mut void)&mut slots[i]); }\n\
                for (mut i := 0; i < 4; i++) { flint_thread_join(hs[i]); }\n\
            }\n\
            println(\"{0} {1} {2}\", HITS.load(Ordering::SeqCst), slots, hs[0] != 0);\n\
        }\n";
    // (the interpreter is slow: fewer steps)
    for (args, steps) in [(&[][..], 100000), (&["--interp"], 2000)] {
        let dir = project(&[("main.fl", &fl.replace("i < 100000", &format!("i < {steps}")))]);
        let (code, out, err) = flint_run(&dir, args);
        assert_eq!(code, 0, "{err}");
        assert_eq!(out, format!("0.50\n0.50\n0.50\n0.50\n{} [10, 20, 30, 40] true\n", 4 * steps));
    }
}

/// `std::thread`: `spawn(void fn())` and `join()`; a handle dropped without
/// `join()` lets the thread run on; the same in the interpreter.
#[test]
fn std_thread_spawn_and_join() {
    if !have_clang() {
        return;
    }
    let fl = "use std::thread;\n\
        use std::sync::Atomic;\n\
        static Atomic<i32> HITS = own Atomic::new(0);\n\
        void fn worker() { for (mut i := 0; i < 100000; i++) { HITS += 1; } }\n\
        void fn hello() { println(\"hello from a thread\"); }\n\
        void fn main() {\n\
            h := own thread::spawn(hello);\n\
            h.join().unwrap();\n\
            mut i32 n = 0;\n\
            while (n < 3) {\n\
                a := own thread::spawn(worker);\n\
                b := own thread::spawn(worker);\n\
                a.join().unwrap();\n\
                b.join().unwrap();\n\
                n++;\n\
            }\n\
            println(\"{0}\", HITS.load(Ordering::SeqCst));\n\
            c := own thread::spawn(worker);\n\
        }\n";
    let dir = project(&[("main.fl", fl)]);
    let (code, out, err) = flint_run(&dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "hello from a thread\n600000\n");
    // (the interpreter is slow: fewer steps)
    let dir = project(&[("main.fl", &fl.replace("i < 100000", "i < 2000"))]);
    let (code, out, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "hello from a thread\n12000\n");
}

/// Small things found while writing examples/esp32_blink: `Ok(v)` of a
/// `Result<void, E>`, `const`s with bit operators stored as data (in a
/// `#![noStd]` program every global must be data) and emitted as LLVM
/// `constant`, and other `[target] flags` compile the modules again.
#[test]
fn void_results_and_constant_data() {
    if !have_clang() {
        return;
    }
    let fl = "const u32 MASK = 0x7 << 12 | 1 << 31;\n\
        const u32 LOW = !(0x7 << 12) & 0xFFFF;\n\
        Result<void, Infallible> fn ok() { return Ok(); }\n\
        void fn main() {\n\
            match (ok()) { Ok(v) => { println(\"{0}\", MASK); } Err(e) => { } }\n\
            println(\"{0}\", LOW);\n\
        }\n";
    let dir = project(&[("main.fl", fl)]);
    let (code, _, err) = build(&dir);
    assert_eq!(code, 0, "{err}");
    assert_eq!(run(&dir), (0, "2147512320\n36863\n".into()));
    let ll = std::fs::read_to_string(dir.join("build").join("main.ll")).unwrap();
    assert!(ll.contains("@\"fl.MASK\" = constant i32 -2147454976"), "{ll}");
}

/// examples/esp32_blink builds for the ESP32-C3 (RISC-V) with a normal clang:
/// the board module comes from flint.toml, the app description is first in
/// flash data, and nothing is left in .bss (which the bootloader does not clear).
#[test]
fn blink_example_builds_for_esp32c3() {
    let riscv = Command::new("clang").args(["--print-targets"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains("riscv32")).unwrap_or(false);
    if !riscv || Command::new("ld.lld").arg("--version").output().is_err() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("esp32_blink");
    let dir = project(&[]);
    std::fs::create_dir_all(dir.join("boards")).unwrap();
    for f in ["main.fl", "hal.fl", "boards/esp32c3.fl", "boards/espidf.fl", "boards/esp32c3.ld"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    std::fs::write(
        dir.join("flint.toml"),
        "[project]\nmain = \"main.fl\"\n[modules]\nboard = \"boards/esp32c3.fl\"\nespidf = \"boards/espidf.fl\"\n[target]\ntriple = \"riscv32-unknown-none-elf\"\n\
         flags = [\"-march=rv32imc\", \"-mabi=ilp32\", \"-fno-zero-initialized-in-bss\"]\nlinkerScript = \"boards/esp32c3.ld\"\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").current_dir(&dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let elf = std::fs::read(dir.join("main.elf")).unwrap_or_else(|_| std::fs::read(dir.join("esp32_blink.elf")).unwrap());
    // ELF entry point (32-bit little-endian, offset 24) = app_main
    let entry = u32::from_le_bytes(elf[24..28].try_into().unwrap());
    assert!((0x4200_0000..0x4240_0000).contains(&entry), "{entry:#x}");   // code in flash (IROM)
    // the app description: magic word 0xABCD5432 in the image
    assert!(elf.windows(4).any(|w| w == 0xABCD5432u32.to_le_bytes()));
    // without the flag something lands in .bss and the linker script refuses it
    std::fs::write(dir.join("flint.toml"), std::fs::read_to_string(dir.join("flint.toml")).unwrap().replace(", \"-fno-zero-initialized-in-bss\"", "")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").current_dir(&dir).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("the bootloader does not clear"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A default method of a trait from another module may use the trait's
/// associated type (`Error`) and the parameters of a generic trait.
#[test]
fn default_methods_of_a_trait_in_another_module() {
    if !have_clang() {
        return;
    }
    let dir = project(&[
        ("out.fl", "pub trait Sink {\n type Error;\n own Result<usize, Error> fn put(mut this, i32 x);\n\
          own Result<void, Error> fn twice(mut this, i32 x) { try this.put(x); try this.put(x); return Ok(); }\n}\n\
          pub trait Scale<K> {\n K fn by(this, K k);\n K fn again(this, K k) { return this.by(this.by(k)); }\n}\n"),
        ("main.fl", "use out::{Sink, Scale};\nstruct S { i32 sum; }\n\
          impl Sink for S {\n type Error = string;\n Result<usize, string> fn put(mut this, i32 x) { if (x < 0) { return Err(\"negative\"); } this.sum += x; return Ok(1); }\n}\n\
          impl Scale<i64> for S { i64 fn by(this, i64 k) { return k * 3; } }\n\
          void fn main() {\n mut s := own S { sum = 0 };\n s.twice(4).unwrap();\n println(\"{0}\", s.sum);\n\
          match (s.twice(-1)) { Ok(v) => { println(\"ok\"); } Err(e) => { println(\"{0}\", e); } }\n println(\"{0}\", s.again(5));\n}\n"),
    ]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(["build", "main.fl", "-o", "prog"]).current_dir(&dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = Command::new(dir.join("prog")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r", ""), "8\nnegative\n45\n");
}

/// Builds a game for the ESP32-C3 with the board modules of `examples/esp32_blink`; its
/// program holds `text`.
fn game_builds_for_esp32c3(name: &str, text: &[u8]) {
    let riscv = Command::new("clang").args(["--print-targets"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains("riscv32")).unwrap_or(false);
    if !riscv || Command::new("ld.lld").arg("--version").output().is_err() {
        return;
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let dir = project(&[]);
    std::fs::create_dir_all(dir.join("esp32_blink").join("boards")).unwrap();
    std::fs::create_dir_all(dir.join(name)).unwrap();
    for f in [&format!("{name}/main.fl"), "esp32_blink/hal.fl", "esp32_blink/boards/esp32c3.fl", "esp32_blink/boards/espidf.fl", "esp32_blink/boards/esp32c3.ld"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    let game = dir.join(name);
    std::fs::write(
        game.join("flint.toml"),
        format!(
            "[project]\nname = \"{name}\"\nmain = \"main.fl\"\n[modules]\nhal = \"../esp32_blink/hal.fl\"\nboard = \"../esp32_blink/boards/esp32c3.fl\"\n\
             espidf = \"../esp32_blink/boards/espidf.fl\"\n[target]\ntriple = \"riscv32-unknown-none-elf\"\n\
             flags = [\"-march=rv32imc\", \"-mabi=ilp32\", \"-fno-zero-initialized-in-bss\"]\nlinkerScript = \"../esp32_blink/boards/esp32c3.ld\"\n"
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").current_dir(&game).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let elf = std::fs::read(game.join(format!("{name}.elf"))).unwrap();
    assert!(elf.windows(text.len()).any(|w| w == text));
}

/// The reaction time game: button, text and clock of the board modules.
#[test]
fn reaction_example_builds_for_esp32c3() {
    game_builds_for_esp32c3("esp32_reaction", b"Too soon!\r");
}

/// Guess the number: formatted text out, typed lines in.
#[test]
fn guess_example_builds_for_esp32c3() {
    game_builds_for_esp32c3("esp32_guess", b"=== Guess the number ===");
}

/// `Read::readLine`, `Terminal::readTyped` and `Write::format` of `examples/esp32_blink/hal.fl`
/// with a keyboard made in the program.
#[test]
fn hal_reads_lines_and_writes_formatted_text() {
    let hal = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/esp32_blink/hal.fl");
    let dir = project(&[("main.fl", r###"use hal::{ErrorType, Read, Write, Terminal, ReadLineError};
use std::fmt;

enum Broken { Broken }

/// The keys pressed on a keyboard; `write` is broken after `room` bytes.
struct Keys { u8[64] keys; usize count; usize at; usize room; }

impl ErrorType for Keys { type Error = Broken; }
impl Read for Keys {
    Result<usize, Broken> fn read(mut this, mut u8[] buf) {
        if (this.at == this.count) { return Ok(0); }
        buf[0] = this.keys[this.at];
        this.at++;
        return Ok(1);
    }
}
impl Write for Keys {
    Result<usize, Broken> fn write(mut this, u8[] buf) {
        if (this.room == 0) { return Err(Broken::Broken); }
        this.room--;
        c := buf[0];
        if (c == 8) { print("<"); } else if (c == b'\r') { print("~"); } else if (c < 128) { print("{0}", (char)c); } else { print("^"); }
        return Ok(1);
    }
    Result<void, Broken> fn flush(mut this) { return Ok(); }
}
impl Terminal for Keys { }

own Keys fn keys(u8[] text) {
    mut k := own Keys { keys = [0; 64], count = text.len, at = 0, room = 1000 };
    foreach (i in 0..<text.len) { k.keys[i] = text[i]; }
    return k;
}

void fn show(own Result<string, ReadLineError<Broken>> r) {
    match (r) {
        Ok(line) => { println("[{0}]", line); }
        Err(e) => {
            match (e) {
                ReadLineError::TooLong => { println("too long"); }
                ReadLineError::NotUtf8 => { println("not text"); }
                ReadLineError::UnexpectedEof => { println("end"); }
                ReadLineError::Other(b) => { println(" broken"); }
            }
        }
    }
}

void fn main() {
    mut u8[6] buf = [0; 6];
    mut a := own keys("ab\r\n\r123456\n1234567\rž\nx\r".bytes());
    foreach (i in 0..<8) { show(own a.readLine(&mut buf)); }
    mut b := own keys([0xFF, b'\r', b'o', b'k', b'\n']);
    foreach (i in 0..<2) { show(own b.readLine(&mut buf)); }
    mut c := own keys("\u{8}abž\u{7f}c\u{1b}\r\n12345ž6\r1234567\u{8}\r".bytes());
    foreach (i in 0..<4) { show(own c.readTyped(&mut buf)); }
    mut d := own keys("abc\r".bytes());
    d.room = 2;
    show(own d.readTyped(&mut buf));
    d.room = 5;
    println(" {0}", d.format("{0}-{1}", 12, "3456").isErr());
    d.room = 100;
    d.format("{0,5}|{1}\r\n", 12, true).unwrap();
}
"###)]);
    std::fs::copy(hal, dir.join("hal.fl")).unwrap();
    let want = "[ab]\n[]\n[123456]\ntoo long\n[ž]\n[x]\nend\nend\nnot text\n[ok]\nab^^< <c~\n[abc]\n123456~\n[123456]\n123456< <~\n[12345]\nend\nab broken\n12-34 true\n   12|true~\n";
    let (code, out, err) = flint_run(&dir, &["--interp"]);
    assert_eq!((code, out.as_str()), (0, want), "{err}");
    if have_clang() {
        let (code, out, err) = flint_run(&dir, &[]);
        assert_eq!((code, out.as_str()), (0, want), "{err}");
        assert!(!err.contains("not yet supported"), "{err}");
    }
}

const SHOW_FORMATS: &str = r###"#![noStd]
use std::fmt;

pub struct Point { pub i32 x; pub i32 y; }
impl Printable for Point { void fn write(this, mut Writer out) { out.format("({0}, {1,3})", this.x, this.y); } }
pub enum Kind { Small, Big(u8) }
pub enum Level { Low, High }
#[derive(Debug, Equatable, Comparable, Hash, Default, Clone)]
pub struct Item { pub i32 id; pub Option<char> mark; pub (u8, bool) t; }
#[derive(Debug)]
pub enum Step { Go(i32), Say { string<'static> text }, Stay }

pub void fn show<W>(mut W o) where W : fmt::Write {
    o.format("plain {{}} žluť\n").unwrap();
    o.format("{0} {1} {0}|{2}|{3}\n", 5, "text", true, 'ž').unwrap();
    o.format("[{0,8}] [{0,-8}] [{1,6}] [{1,-6}]\n", -42, "žlu").unwrap();
    p := own Point { x = 3, y = -7 };
    o.format("{0} [{0,14}] [{0,-14}] [{0,2}]\n", p).unwrap();
    i64 min = -9223372036854775807 - 1;
    u64 max = 18446744073709551615;
    o.format("{0} {1} {2}\n", min, max, (u8)255).unwrap();
    u128 big = 340282366920938463463374607431768211455;
    i128 low = -170141183460469231731687303715884105728;
    o.format("{0} {1} {2} {3} {4}\n", big, low, (u128)10000, (u128)65536, (u64)0).unwrap();
    o.format("{0:X} {0:x8} {1:X} {2:X4} {3:X} {4:X}\n", 48879, -1, (u8)10, big, low).unwrap();
    o.format("{0:D5} {1:D5} {0:N0} {2:N} {2:F1} {3:P0} {4:P} {2:G}\n", 42, -42, 1234567, 5, 0).unwrap();
    o.format("{0:E} {0:e2} {1:E0} {2:E3} {3:E1} {4:E}\n", 1234567, 25, -99999, 0, max).unwrap();
    o.format("{0} {1} {2} {3}\n", [1, 2, 3], (1, "a"), Kind::Big(7), Level::High).unwrap();
    o.format("{0,12}|{1,-12}|{2,8}\n", [1, 2], Kind::Small, Some(5)).unwrap();
    o.format("{0}\n", 1000000).unwrap();
    o.format("{0:?} {1:?} {2:?} {3:?}\n", "a\"\n", 'x', [1, 2], (true, 7)).unwrap();
    o.format("{0:?} {0:?} [{1,-12:?}]\n", Item { id = 1, mark = Some('q'), t = (2, true) }, Step::Go(-1)).unwrap();
    o.format("{0:?} {1:?} {2:?}\n", Item::default(), Step::Say { text = "hi" }, Step::Stay).unwrap();
}
"###;

/// `impl fmt::Write` and `out.format(...)` give the same text in a `#![noStd]` program
/// (no heap, no C library) as in a normal one, and a panic shows its values.
#[test]
fn no_std_format_matches_the_normal_one() {
    let host = "use std::fmt;\nuse show;\nstruct Out { }\n\
        impl fmt::Write for Out { Result<void, fmt::Error> fn writeText(mut this, string text) { print(\"{0}\", text); return Ok(); } }\n\
        void fn main() { mut o := own Out { }; show::show(mut o); }\n";
    let dir = project(&[("main.fl", host), ("show.fl", SHOW_FORMATS)]);
    let (code, want, err) = flint_run(&dir, &["--interp"]);
    assert_eq!(code, 0, "{err}");
    assert!(want.contains("[     -42] [-42     ] [   žlu] [žlu   ]\n"), "{want}");
    assert!(want.contains("340282366920938463463374607431768211455 -170141183460469231731687303715884105728 10000 65536 0\n"), "{want}");
    assert!(want.ends_with("\"a\\\"\\n\" 'x' [1, 2] (true, 7)\nItem { id = 1, mark = Some('q'), t = (2, true) } Item { id = 1, mark = Some('q'), t = (2, true) } [Go(-1)      ]\nItem { id = 0, mark = None, t = (0, false) } Say { text = \"hi\" } Stay\n"), "{want}");
    if !have_clang() {
        return;
    }
    let (code, out, err) = flint_run(&dir, &[]);
    assert_eq!((code, &out), (0, &want), "{err}");
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) || Command::new("ld.lld").arg("--version").output().is_err() {
        return;
    }
    let bare = project(&[("main.fl", r###"#![noStd]
#![noMain]
use std::fmt;
use show;
asm(".globl _start", "_start:", "  call app_main", "  ud2");
unsafe void fn put(string text) {
    unsafe {
        b := text.bytes();
        mut u64 r = 1; mut u64 c = 0; mut u64 d = 0;
        *const u8 p = &b[0];
        asm("syscall", inout("rax") r, in("rdi") 1, in("rsi") p, in("rdx") b.len, lateout("rcx") c, lateout("r11") d);
    }
}
#[panicHandler]
void fn onPanic(PanicInfo info) {
    unsafe { put("panic: "); put(info.message); put("\n"); asm("syscall", in("rax") 60, in("rdi") 7); }
    while (true) { }
}
struct Out { i32 left; }
impl fmt::Write for Out {
    Result<void, fmt::Error> fn writeText(mut this, string text) {
        if (this.left == 0) { return Err(fmt::Error { }); }
        this.left--;
        unsafe { put(text); }
        return Ok();
    }
}
#[unsafe(export)]
extern "C" void fn app_main() {
    mut o := own Out { left = 100000 };
    show::show(mut o);
    mut few := own Out { left = 2 };
    r := few.format("a{0}b{0}c{0}", 1);
    o.format("\nfailed: {0}\n", r.isErr()).unwrap();
    n := i32::parse(" 123 ").unwrap();
    panic("value {0,6} {1} is ž too long", n, show::Point { x = 1, y = 2 });
}
"###), ("show.fl", SHOW_FORMATS)]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").arg(bare.join("main.fl")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = Command::new(bare.join("main.elf")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{want}a1\nfailed: true\npanic: value    123 (1,   2) is ž too long\n"));
    assert_eq!(out.status.code(), Some(7));
}

/// Decimal numbers cannot be formatted in a `#![noStd]` program yet; the error is at the value.
#[test]
fn no_std_format_has_no_decimal_numbers() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", r###"#![noStd]
#![noMain]
use std::fmt;
#[panicHandler]
void fn onPanic(PanicInfo info) { while (true) { } }
struct Out { }
impl fmt::Write for Out { Result<void, fmt::Error> fn writeText(mut this, string text) { return Ok(); } }
#[unsafe(export)]
extern "C" void fn app_main() {
    mut o := own Out { };
    o.format("{0}\n", 1.5).unwrap();
}
"###)]);
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").arg(dir.join("main.fl")).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("cannot write numbers with decimals yet") && err.contains("main.fl:11:"), "{err}");
}

/// Unused functions and their data are left out of the program (sections +
/// `--gc-sections` / `-dead_strip` / `/OPT:REF`); exported ones stay.
/// (Text literals share one section, so they stay, like in C.)
#[test]
fn unused_code_is_left_out() {
    if !have_clang() {
        return;
    }
    let dir = project(&[(
        "main.fl",
        "const u32[4] UNUSED = [0x51A7E001, 0x51A7E002, 0x51A7E003, 0x51A7E004];\n\
         const u32[4] KEPT = [0x6B9E7001, 0x6B9E7002, 0x6B9E7003, 0x6B9E7004];\n\
         void fn unused(usize i) { println(\"{0}\", UNUSED[i]); }\n\
         #[unsafe(export)]\npub extern \"C\" void fn keptForC(usize i) { println(\"{0}\", KEPT[i]); }\n\
         void fn main() { println(\"ok\"); }\n",
    )]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(run(&dir), (0, "ok\n".to_string()));
    let bin = std::fs::read(dir.join("app.exe")).unwrap();
    let has = |n: u32| bin.windows(4).any(|w| w == n.to_le_bytes());
    assert!(!has(0x51A7E003));
    assert!(has(0x6B9E7003));
}

/// Line ends are written as they are, on Windows too (like in Rust).
#[test]
fn line_ends_are_not_changed() {
    if !have_clang() {
        return;
    }
    let dir = project(&[("main.fl", "void fn main() { println(\"a\\r\\nb\"); print(\"{0}\\n\", 5); eprintln(\"e\"); }")]);
    let (code, out, err) = build(&dir);
    assert_eq!(code, 0, "{out}{err}");
    let native = Command::new(dir.join("app.exe")).output().unwrap();
    let interp = Command::new(env!("CARGO_BIN_EXE_flint")).args(["run", "--interp"]).arg(dir.join("main.fl")).output().unwrap();
    for (how, out) in [("native", native), ("interpreter", interp)] {
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a\r\nb\n5\n", "{how}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "e\n", "{how}");
    }
}
