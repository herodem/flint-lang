//! Tests of functions written inside functions.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_inner_fn_test_{}_{n}.fl", std::process::id()));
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



/// Runs in the interpreter and, when clang is there, natively: both print `expected`.
fn prints(src: &str, expected: &str) {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "{err}");
    assert_eq!(out, expected);
    if Command::new("clang").arg("--version").output().is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("flint_inner_fn_native_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.fl"), src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg(dir.join("main.fl")).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(text, expected, "native: {}", String::from_utf8_lossy(&out.stderr));
}

fn fails(src: &str, texts: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "should not compile");
    for t in texts {
        assert!(err.contains(t), "missing `{t}` in:\n{err}");
    }
    assert!(!err.contains('\u{2BA}'), "a hidden name is shown:\n{err}");
}

#[test]
fn called_before_it_is_written_and_by_itself() {
    prints(
        "void fn main() {
    println(\"{0}\", fact(4));
    i32 fn fact(i32 n) {
        if (n < 2) { return 1; }
        return n * fact(n - 1);
    }
    println(\"{0} {1}\", isEven(10), isOdd(10));
    bool fn isEven(u32 n) { return n == 0 ? true : isOdd(n - 1); }
    bool fn isOdd(u32 n) { return n == 0 ? false : isEven(n - 1); }
}",
        "24\ntrue false\n",
    );
}

#[test]
fn seen_only_in_its_block() {
    prints(
        "i32 fn size() { return 1; }
void fn main() {
    println(\"{0}\", size());
    {
        println(\"{0}\", size());
        i32 fn size() { return 2; }
        if (true) {
            i32 fn size() { return 3; }
            println(\"{0}\", size());
        }
    }
    other();
}
void fn other() {
    println(\"{0}\", size());
    i32 fn size() { return 4; }
}",
        "1\n2\n3\n4\n",
    );
    fails("void fn main() { i32 fn fact(i32 n) { return n; } println(\"{0}\", fact(1)); }\nvoid fn other() { fact(4); }", &["cannot find variable `fact`", ":2:19"]);
    fails("void fn main() { { i32 fn deep() { return 1; } } deep(); }", &["cannot find variable `deep`"]);
}

#[test]
fn does_not_see_variables() {
    fails(
        "void fn main() {\n    bonus := 10;\n    i32 fn add(i32 x) { return x + bonus; }\n    println(\"{0}\", add(1));\n}",
        &["`bonus` is a variable of the function around this one", "use a closure", ":3:36"],
    );
    fails("void fn f(mut i32 x) { void fn g() { x = 1; } g(); }\nvoid fn main() { }", &["`x` is a variable of the function around this one"]);
    // also when a function of the file around has the name
    fails("void fn main() { foreach (i in 0..3) { i32 fn g() { return i; } println(\"{0}\", g()); } }", &["`i` is a variable of the function around this one"]);
    fails(
        "struct P { i32 hp; }\nimpl P { i32 fn f(this) { return g(); i32 fn g() { return this.hp; } } i32 fn k(this) { i32 fn h(Self p) { return 1; } return 1; } }\nvoid fn main() { }",
        &["does not see `this`", "does not know `Self`"],
    );
    fails("T fn id<T>(T a) where T : Copy { T fn k(T b) { return b; } return a; }\nvoid fn main() { }", &["`T` is a type parameter of the code around this function"]);
}

#[test]
fn sees_functions_and_constants_around() {
    prints(
        "const i32 TEN = 10;
i32 fn half(i32 n) { return n / 2; }
void fn main() {
    const usize LEN = 3;
    const usize MORE = LEN + 1;
    println(\"{0} {1}\", sum([1, 2, 3, 4]), outer());
    i32 fn sum(i32[MORE] a) { mut s := 0; foreach (x in a) { s += x; } return s; }
    i32 fn outer() {
        return inner() + 1;
        i32 fn inner() { return half(TEN) * 100 + (i32)LEN; }
    }
    const i32 fn sq(i32 x) { return x * x; }
    const i32 SQ = sq(7);
    i32 fn show() { return SQ; }
    println(\"{0} {1}\", SQ, show());
}",
        "10 504\n49 49\n",
    );
    // a constant made for the type parameter of the function around
    fails(
        "use std::mem;\nusize fn f<T>(T a) where T : Copy { const usize S = mem::sizeOf<T>(); usize fn g() { return S; } return g(); }\nvoid fn main() { println(\"{0}\", f(1)); }",
        &["the value of the constant `S` needs something that only the function around has"],
    );
    // ... is fine when the function does not use it
    prints(
        "use std::mem;\nusize fn f<T>(T a) where T : Copy { const usize S = mem::sizeOf<T>(); usize fn g() { return 1; } return g() + S; }\nvoid fn main() { println(\"{0}\", f((u8)1)); }",
        "2\n",
    );
}

#[test]
fn in_methods_closures_and_generic_code() {
    prints(
        "struct Player { i32 hp; }
impl Player { i32 fn score(this) { return twice(this.hp); i32 fn twice(i32 n) { return n * 2; } } }
trait Shape { i32 fn sides(this); i32 fn half(this) { return h(this.sides()); i32 fn h(i32 n) { return n / 2; } } }
trait Same<T = Self> { i32 fn code(this, T other) { return c(); i32 fn c() { return 6; } } }
impl Shape for Player { i32 fn sides(this) { return 8; } }
impl Same for Player { }
T fn pick<T>(T a, T b) where T : Copy {
    return choose(a, b, false);
    X fn choose<X>(X a, X b, bool first) where X : Copy { return first ? a : b; }
}
i32 fn apply(i32 fn(i32) f, i32 x) { return f(x); }
void fn main() {
    p := own Player { hp = 10 };
    println(\"{0} {1} {2}\", p.score(), p.half(), p.code(p));
    println(\"{0} {1}\", pick(1, 2), pick('a', 'b'));
    add := 1;
    g := i32 fn(i32 x) => { return dbl(x) + add; i32 fn dbl(i32 y) { return y * 2; } };
    println(\"{0} {1}\", g(21), apply(neg, 5));
    i32 fn neg(i32 x) { return -x; }
}",
        "20 4 6\n2 b\n43 -5\n",
    );
}

#[test]
fn in_other_blocks() {
    prints(
        "enum Day { Sat, Mon }
struct P { i32 x; }
i32 fn work(Day d) {
    match (d) {
        Day::Sat => { return a(); i32 fn a() { return 1; } }
        Day::Mon => { i32 fn a() { return 2; } return a(); }
    }
}
void fn main() {
    println(\"{0} {1}\", work(Day::Sat), work(Day::Mon));
    using (mut p := own P { x = 1 }) { .x = two(); println(\"{0}\", .x); i32 fn two() { return 2; } }
    foreach (i in 0..<2) { println(\"{0}\", f(i)); i32 fn f(i32 i) { return i + 10; } }
}",
        "1 2\n2\n10\n11\n",
    );
}

#[test]
fn unsafe_and_attributes() {
    prints(
        "void fn main() {
    unsafe i32 fn danger(i32 x) { return x; }
    extern \"C\" i32 fn twice(i32 n) { return n * 2; }
    #[trackCaller] i32 fn first(i32[] a) { return a[0]; }
    unsafe { println(\"{0} {1} {2}\", danger(3), twice(4), first([5])); }
}",
        "3 8 5\n",
    );
    fails("void fn main() { unsafe i32 fn danger() { return 1; } danger(); }", &["unsafe"]);
    fails("void fn main() { pub i32 fn a() { return 1; } a(); }", &["`pub` is not written on a function inside another one"]);
}

#[test]
fn names_that_are_taken() {
    fails("void fn main() { void fn a() { } void fn a() { } a(); }", &["function `a` is defined more than once in this block"]);
    fails("struct P { i32 x; }\nvoid fn main() { void fn P() { } }", &["`P` is the name of a struct"]);
    fails("void fn main() { void fn a() { } a := 1; }", &["`a` is already the name of a function"]);
    fails("void fn main() { void fn panic() { } }", &["`panic` is built into Flint"]);
    // hides a function of the library, like one of the file does
    prints("void fn main() { println(\"{0}\", max(1, 2)); i32 fn max(i32 a, i32 b) { return a * 100 + b; } }", "102\n");
}

#[test]
fn errors_inside() {
    fails("void fn main() { i32 fn a() { return \"x\"; } println(\"{0}\", a()); }", &["expected `i32`, found `string`"]);
    fails("void fn main() { i32 fn a(i32 n) { } a(\"x\"); }", &["expected `i32`, found `string`"]);
}

#[test]
fn in_a_module() {
    let dir = std::env::temp_dir().join(format!("flint_inner_fn_mod_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shapes.fl"), "pub i32 fn area(i32 a) { return sq(a) + ONE; i32 fn sq(i32 x) { return x * x * TWO; } const i32 TWO = 2; }\nconst i32 ONE = 1;\npub T fn same<T>(T a) where T : Copy { return give(a); T2 fn give<T2>(T2 x) where T2 : Copy { return x; } }\n").unwrap();
    std::fs::write(dir.join("main.fl"), "use shapes::*;\nvoid fn main() { println(\"{0} {1}\", area(3), same(4)); i32 fn sq(i32 x) { return x; } println(\"{0}\", sq(5)); }\n").unwrap();
    for args in [&["run", "--interp"][..], &["run"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).arg(dir.join("main.fl")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), "19 4\n5\n", "{}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn definition_and_uses() {
    let src = "void fn main() {\n    println(\"{0}\", fact(4));\n    // Factorial.\n    i32 fn fact(i32 n) { return n < 2 ? 1 : n * fact(n - 1); }\n}\n";
    let path = std::env::temp_dir().join(format!("flint_inner_fn_def_{}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let ask = |what: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).args([what, "--line", "1", "--col", "20"]).arg(&path).output().unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let (def, refs) = (ask("def"), ask("refs"));
    let _ = std::fs::remove_file(&path);
    assert!(def.contains("i32 fn fact(i32 n)") && def.contains("Factorial."), "{def}");
    assert_eq!(refs.matches("\"range\"").count(), 3, "{refs}");
}
