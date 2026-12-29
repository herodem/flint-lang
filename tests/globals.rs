//! Tests of global variables (`const`, `static`, `static mut`), `const fn`,
//! `const` inside functions and variables that get their value later.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_global_test_{}_{n}.fl", std::process::id()));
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

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

/// Runs a program that must fail at run time; returns its error output.
#[allow(dead_code)]
fn run_err(src: &str) -> String {
    let (ok, _, err) = flint("run", src);
    assert!(!ok, "program was expected to fail at run time");
    err
}
#[test]
fn globals_example_runs() {
    let out = run_ok(&example("globals.fl"));
    assert_eq!(out, "Hello\n7\n8\n16\n2\n[42, 1, 1, 1, 1, 1, 1, 1]\n[4, 9]\nHello from Flint\n");
}

#[test]
fn constants_are_computed_in_any_order() {
    let out = run_ok(
        r#"
const i32 B = A * 2;
const i32 A = 3;
static i32[A] ROW = [1, 2, 3];
static i32 LAST = ROW[$];
static usize LEN = ROW.len;
const f64 HALF = (f64)A / 2.0;
static bool BIG = B > 5;
static (i32, string) PAIR = (A, "three");
const i32 fn cube(i32 x) { return x * x * x; }
static i32 C = cube(B);

void fn main() {
    println("{0}", B);
    println("{0}", LAST);
    println("{0}", LEN);
    println("{0}", HALF);
    println("{0}", BIG);
    println("{0}", PAIR.1);
    println("{0}", C);
}
"#,
    );
    assert_eq!(out, "6\n3\n3\n1.5\ntrue\nthree\n216\n");
}

#[test]
fn constants_as_array_lengths_and_counts() {
    let out = run_ok(
        r#"
const i32 N = 3;
const u8 M = 2;
i32 fn sum(i32[N] a) {
    mut s := 0;
    foreach (x in a) { s += x; }
    return s;
}
struct Grid { i32[M][N] cells; }

void fn main() {
    i32[N] a = [1, 2, 3];
    println("{0}", sum(a));
    b := [7; N * 2];
    println("{0}", b.len);
    g := own Grid { cells = [0; M, N] };
    println("{0}", g.cells[1].len);
}
"#,
    );
    assert_eq!(out, "6\n6\n3\n");
}

#[test]
fn constant_values_must_be_known_when_compiling() {
    check_err(
        "static mut i32 c = 0;\nstatic i32 K = c + 1;\nvoid fn main() {}",
        &["`c` is a `static mut`, so it cannot be used in the value of a `static`"],
    );
    check_err(
        "i32 fn f() { return 1; }\nconst i32 K = f();\nvoid fn main() {}",
        &["`f` is not a `const fn`, so it cannot be called in the value of a `const`", "mark it `const`"],
    );
    check_err(
        "static mut i32 a = 1;\nstatic mut i32 b = a;\nvoid fn main() {}",
        &["`a` is a `static mut`"],
    );
    check_err(
        "static i32 fn(i32) F = i32 fn(i32 x) => x;\nvoid fn main() {}",
        &["a lambda cannot be the value of a global"],
    );
    check_err("const i32 A = B + 1;\nconst i32 B = A * 2;\nvoid fn main() {}", &["depends on itself", "`A` needs `B` needs `A`"]);
    check_err("const u8 X = 200 + 100;\nvoid fn main() {}", &["the value 300 does not fit into `u8`"]);
}

#[test]
fn const_fn_rules() {
    // A `const fn` may only call other `const fn` functions.
    check_err(
        "i32 fn f() { return 1; }\nconst i32 fn g() { return f(); }\nvoid fn main() {}",
        &["`f` is not a `const fn`, so it cannot be called in a `const fn`"],
    );
    check_err("const i32 fn g() { println(\"{0}\", 1); return 1; }\nvoid fn main() {}", &["`std::console::println` is not a `const fn`"]);
    check_err(
        "static mut i32 c = 0;\nconst i32 fn g() { return c; }\nvoid fn main() {}",
        &["`c` is a `static mut`, so it cannot be used in a `const fn`"],
    );
    check_err(
        "static mut i32 c = 0;\nconst void fn g() { c++; }\nvoid fn main() {}",
        &["`c` is a `static mut`, so it cannot be used in a `const fn`"],
    );
    check_err(
        "const i32 fn g(i32 fn(i32) f) { return f(1); }\nvoid fn main() {}",
        &["a function value cannot be called in a `const fn`"],
    );
    check_err(
        "struct P { i32 x; }\nimpl P { i32 fn get(this) { return this.x; } }\nconst i32 fn g(P p) { return p.get(); }\nvoid fn main() {}",
        &["method `get` is not a `const fn`"],
    );
    check_err(
        "T fn big<T>(T a, T b) where T : Comparable { return a < b ? b : a; }\nstatic i32 B = big(1, 2);\nvoid fn main() {}",
        &["`big` is not a `const fn`"],
    );
    check_err(
        "trait Area { f64 fn area(this); }\nconst f64 fn total<T>(T x) where T : Area { return x.area(); }\nvoid fn main() {}",
        &["the trait method `area` cannot be called in a `const fn`"],
    );
    // Loops, local variables, `const` and `static` values and other `const fn` are fine;
    // a `const fn` can also be called while the program runs.
    let out = run_ok(
        r#"
const i32 BASE = 10;
static i32[3] W = [1, 2, 3];
struct P { i32 x; i32 y; }
impl P {
    const i32 fn sum(this) { return this.x + this.y; }
    const own P fn origin() { return P { x = 0, y = 0 }; }
}
const i32 fn fact(i32 n) {
    mut r := 1;
    for (mut i := 2; i <= n; i++) { r *= i; }
    return r;
}
const i32 fn weighted(i32 n) {
    mut s := 0;
    foreach (w in W) { s += w * n; }
    return s + BASE + P { x = 1, y = 2 }.sum() + P::origin().x;
}
static i32 F = fact(5);
const i32 G = weighted(2);
static P ORIGIN = own P::origin();

void fn main() {
    println("{0}", F);
    println("{0}", G);
    println("{0}", ORIGIN.x);
    mut n := 3;
    n++;
    println("{0}", fact(n));
}
"#,
    );
    assert_eq!(out, "120\n25\n0\n24\n");
}

#[test]
fn array_lengths_need_integer_constants() {
    check_err(
        "static mut i32 n = 3;\nvoid fn main() { i32[n] a = [1, 2, 3]; }",
        &["the length of an array must be a `const`, but `n` is `static mut`"],
    );
    check_err(
        "static i32 n = 3;\nvoid fn main() { i32[n] a = [1, 2, 3]; }",
        &["the length of an array must be a `const`, but `n` is a `static`", "const i32 n"],
    );
    check_err("void fn main() { i32[K] a = [1, 2, 3]; }", &["cannot find the constant `K`"]);
    check_err("const f64 K = 2.0;\nvoid fn main() { i32[K] a = [1, 2]; }", &["`K` cannot be used as a length"]);
    check_err("void fn main() { n := 3; a := [0; n]; }", &["must be known when the program is compiled"]);
    check_err(
        "void fn main() { i32 n = 3; i32[n] a = [1, 2, 3]; }",
        &["but `n` is a variable", "const i32 n"],
    );
}

#[test]
fn constants_cannot_change() {
    check_err(
        "const i32 K = 5;\nvoid fn main() { K = 6; }",
        &["cannot assign to `K`: it is a `const`", "static mut i32 K"],
    );
    check_err(
        "static i32 K = 5;\nvoid fn main() { K = 6; }",
        &["cannot assign to `K`: it is a `static` that is not `mut`", "static mut i32 K"],
    );
    check_err("static i32[2] K = [1, 2];\nvoid fn main() { K[0] = 6; }", &["the global `K` is not `mut`"]);
    check_err("const i32 K = 5;\nvoid fn main() { K++; }", &["`K` is a `const`"]);
    check_err("static i32[2] K = [1, 2];\nvoid fn main() { foreach (mut x in K) { x = 1; } }", &["the global `K` is not `mut`"]);
}

#[test]
fn local_constants() {
    let out = run_ok(
        r#"
const i32 fn twice(i32 x) { return x * 2; }
void fn main() {
    const i32 N = 3;
    const i32 M = N * 2 - 1;
    i32[M] a = [0; M];
    println("{0}", a.len);
    const i32 T = twice(M);
    println("{0}", T);
    const string NAME = "flint";
    s := NAME;
    println("{0}", s);
    if (true) {
        const i32 N2 = N * 10;
        i32[N2] b = [1; N2];
        println("{0}", b.len);
    }
}
"#,
    );
    assert_eq!(out, "5\n10\nflint\n30\n");
    check_err(
        "void fn main() { x := 3; const i32 N = x + 1; }",
        &["the value of `N` must be known when the program is compiled", "`x` is a variable"],
    );
    check_err(
        "i32 fn f() { return 1; }\nvoid fn main() { const i32 N = f(); }",
        &["`f` is not a `const fn`, so it cannot be called in the value of a `const`"],
    );
    check_err("void fn main() { const i32 N = 1; N = 2; }", &["cannot assign to `N`: it is a `const`", "mut i32 N"]);
    check_err("void fn main() { const u8 N = 300; }", &["300"]);
}

#[test]
fn mut_globals_change_from_any_function() {
    let out = run_ok(
        r#"
struct Stats { i32 calls; i32 last; }
static mut u32 counter = 0;
static mut Stats stats = Stats { calls = 0, last = 0 };
static mut i32[3] buf = [0; 3];

impl Stats {
    void fn note(mut this, i32 what) {
        this.calls++;
        this.last = what;
    }
}

void fn tick() { unsafe { counter += 2; } }
void fn main() {
    tick();
    tick();
    unsafe {
        println("{0}", counter);
        // Fields and elements are read and written directly ...
        stats.calls = stats.calls + 1;
        buf[2] = 5;
        // ... a method or a function that needs a borrow gets a pointer.
        p := &raw mut stats;
        (*p).note(7);
        println("{0}", stats.calls);
        println("{0}", stats.last);
        b := &raw mut buf;
        (*b)[0] = 9;
        println("{0}", buf);
        snap := buf;          // a copy of the whole array
        println("{0}", snap[0] + snap[2]);
    }
}
"#,
    );
    assert_eq!(out, "4\n2\n7\n[9, 0, 5]\n14\n");
}

#[test]
fn static_mut_is_never_borrowed() {
    let src = |body: &str| {
        format!(
            "struct P {{ i32 age; }}\nimpl P {{ void fn grow(mut this) {{ this.age++; }} i32 fn get(this) {{ return this.age; }} }}\nstatic mut i32[4] buf = [0; 4];\nstatic mut P cur = P {{ age = 2 }};\nstatic mut string W = \"w\";\nvoid fn f(mut i32[] a) {{}}\nvoid fn main() {{ unsafe {{ {body} }} }}"
        )
    };
    for (body, name) in [
        ("s := buf[0..2];", "buf"),
        ("m := mut buf;", "buf"),
        ("f(mut buf);", "buf"),
        ("foreach (mut x in buf) { x = 1; }", "buf"),
        ("cur.grow();", "cur"),
        ("println(\"{0}\", cur.get());", "cur"),
    ] {
        check_err(&src(body), &[&format!("cannot borrow the `static mut` `{name}`"), "take a pointer"]);
    }
}

#[test]
fn globals_cannot_be_given_away() {
    check_err(
        "struct N { i32 v; }\nstatic N W = N { v = 1 };\nvoid fn take(own N s) {}\nvoid fn main() { take(own W); }",
        &["cannot give away the global `W`", "own W.copy()"],
    );
    check_err("struct N { i32 v; }\nstatic N W = N { v = 1 };\nstruct H { N s; }\nvoid fn main() { h := own H { s = W }; }", &["cannot give away the global `W`"]);
    check_err("struct N { i32 v; }\nstatic mut N W = N { v = 1 };\nvoid fn main() { unsafe { x := own W; } }", &["cannot give away the global `W`"]);
    check_err(
        "struct N { i32 v; }\nstatic N W = N { v = 1 };\nN fn get() { return W; }\nvoid fn main() {}",
        &["nothing borrowed", "`&'static N fn` to return a borrow of a `static`"],
    );
}

#[test]
fn statics_are_shared_and_consts_are_new() {
    let out = run_ok(
        r#"
static string SHARED = "shared";
const string FRESH = "fresh";
struct H { string s; }

void fn main() {
    a := SHARED;          // a read borrow of the one stored value
    println("{0}", a);
    mut b := FRESH;       // a new value, owned by `b`
    b = SHARED;           // text is static: just another view of it
    println("{0}", b);
    h := own H { s = FRESH }; // no `own` / `.copy()` needed
    println("{0}", h.s);
}
"#,
    );
    assert_eq!(out, "shared\nshared\nfresh\n");
    check_err("struct N { i32 v; }\nconst N F = N { v = 1 };\nvoid fn main() { x := own F; }", &["`own` is not needed: `F` is a `const`"]);
}

#[test]
fn static_mut_needs_unsafe() {
    check_err(
        "static mut i32 c = 0;\nvoid fn main() { c++; }",
        &["`c` is a `static mut`, so it can be used only inside `unsafe { }`"],
    );
    check_err("static mut i32 c = 0;\nvoid fn main() { println(\"{0}\", c); }", &["can be used only inside `unsafe { }`"]);
    check_err("static mut i32[2] b = [0; 2];\nvoid fn main() { foreach (mut x in b) { x = 1; } }", &["`b` is a `static mut`"]);
    check_err(
        "struct S { i32 c; }\nimpl S { i32 fn get(this) { return this.c; } }\nstatic mut S s = S { c = 1 };\nvoid fn main() { println(\"{0}\", s.get()); }",
        &["`s` is a `static mut`"],
    );
    check_err("static mut i32 c = 0;\nvoid fn main() { p := &c; }", &["`c` is a `static mut`"]);
    // Inside `unsafe` it works; a `static` without `mut` needs no `unsafe`.
    let out = run_ok(
        "static mut i32 c = 0;\nstatic i32 S = 5;\nvoid fn add(i32 n) { unsafe { c += n; } }\nvoid fn main() { add(S); add(2); unsafe { println(\"{0}\", c); } }",
    );
    assert_eq!(out, "7\n");
}

#[test]
fn old_forms_are_explained() {
    check_err("i32 X = 1;\nvoid fn main() {}", &["a global variable must be declared `const` or `static`", "const i32 X", "static i32 X"]);
    check_err("mut i32 X = 1;\nvoid fn main() {}", &["must be declared `const` or `static`", "static mut i32 X"]);
    check_err("inline i32 X = 1;\nvoid fn main() {}", &["`inline` is not used any more", "const i32 X"]);
    check_err("readonly i32 X;\nvoid fn main() {}", &["`readonly` is not used any more", "variable in `main`"]);
    check_err("readonly i32 X = 1;\nvoid fn main() {}", &["`readonly` is not used any more", "static i32 X"]);
}

#[test]
fn declaration_errors() {
    check_err("MAX := 5;\nvoid fn main() {}", &["global `MAX` needs a type"]);
    check_err("static i32 Y;\nvoid fn main() {}", &["global `Y` needs a value", "static i32 Y = 0;"]);
    check_err("const mut i32 Z = 1;\nvoid fn main() {}", &["a `const` cannot be `mut`", "static mut i32 Z"]);
    check_err("const i32 X = 1;\nstatic i32 X = 2;\nvoid fn main() {}", &["global `X` is already declared"]);
    check_err("const i32 main = 1;\nvoid fn main() {}", &["`main` is already the name of a function"]);
    check_err("static mut i32[] S = [1];\nvoid fn main() {}", &["a `static mut` cannot be a slice"]);
    check_err("const i32 X = 1;\nvoid fn main() { X := 3; }", &["`X` is already the name of a global variable"]);
    check_err("static i32 X = 1;\nvoid fn f(i32 X) {}\nvoid fn main() {}", &["`X` is already the name of a global variable"]);
}

// ----- variables that get their value later --------------------------------------

#[test]
fn deferred_values() {
    let out = run_ok(
        r#"
struct P { i32 x; }
i32 fn pick(bool big) {
    i32 n;
    if (big) {
        n = 100;
    } else if (!big) {
        n = 1;
    } else {
        return 0;
    }
    return n;
}

void fn main() {
    i32 a;
    a = 5;
    println("{0}", a);
    println("{0}", pick(true) + pick(false));
    string s;
    s = "text";
    println("{0}", s);
    P p;
    p = own P { x = 3 };
    println("{0}", p.x);
    mut i32 m;
    m = 1;
    m = m + 1;
    println("{0}", m);
    i32 k;
    while (true) {
        k = 7;
        break;
    }
    println("{0}", k);
    i32 r;
    match (i32::parse("42")) {
        Ok(v) => { r = v; }
        Err(e) => { r = -1; }
    }
    println("{0}", r);
}
"#,
    );
    assert_eq!(out, "5\n101\ntext\n3\n2\n7\n42\n");
}

#[test]
fn deferred_value_errors() {
    check_err(
        "void fn main() { i32 x; println(\"{0}\", x); }",
        &["`x` is used before it gets a value", "declared here without a value"],
    );
    check_err(
        "void fn main() { i32 x; if (true) { x = 1; } println(\"{0}\", x); }",
        &["`x` may be used before it gets a value"],
    );
    check_err(
        "void fn main() { i32 x; x = 1; x = 2; }",
        &["`x` already has a value", "mut i32 x;"],
    );
    check_err(
        "void fn main() { i32 x; if (true) { x = 1; } x = 2; }",
        &["`x` may already have a value here"],
    );
    check_err(
        "void fn main() { i32 x; mut i := 0; while (i < 3) { x = i; i++; } }",
        &["`x` may already have a value here", "earlier round of a loop"],
    );
    check_err(
        "struct P { i32 x; }\nvoid fn main() { P p; p.x = 1; }",
        &["`p` is used before it gets a value"],
    );
    check_err(
        "void fn main() { i32[3] a; a[0] = 1; }",
        &["`a` is used before it gets a value"],
    );
    check_err("void fn main() { mut i32 x; x++; }", &["`x` is used before it gets a value"]);
}
