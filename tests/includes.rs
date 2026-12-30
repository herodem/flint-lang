//! Tests of `includeStr` / `includeBytes` (files put into the program when it is
//! compiled) and of `const` / `static` slices (`const u8[] A = [1, 2, 3];`).

use std::path::{Path, PathBuf};
use std::process::Command;

/// A new empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flint_include_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `flint <args> <dir>/main.fl`, started in another folder: (success, stdout, stderr without colors).
fn flint(args: &[&str], dir: &Path) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).arg(dir.join("main.fl")).current_dir(std::env::temp_dir()).output().unwrap();
    let strip = |b: &[u8]| {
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
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn has_clang() -> bool {
    Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok()
}

/// Runs `main.fl` in the interpreter and (when clang is there) natively; both must agree.
fn run_both(dir: &Path) -> String {
    let (ok, out, err) = flint(&["run", "--interp"], dir);
    assert!(ok, "program failed:\n{err}");
    if has_clang() {
        let (ok, native, err) = flint(&["run"], dir);
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
    out
}

fn run_src(name: &str, files: &[(&str, &[u8])], src: &str) -> String {
    let dir = folder(name);
    for (f, bytes) in files {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), bytes).unwrap();
    }
    std::fs::write(dir.join("main.fl"), src).unwrap();
    let out = run_both(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The errors of a program that must not compile.
fn errors(name: &str, files: &[(&str, &[u8])], src: &str) -> String {
    let dir = folder(name);
    for (f, bytes) in files {
        std::fs::write(dir.join(f), bytes).unwrap();
    }
    std::fs::write(dir.join("main.fl"), src).unwrap();
    let (ok, _, err) = flint(&["check"], &dir);
    assert!(!ok, "the program compiles");
    let _ = std::fs::remove_dir_all(&dir);
    err
}

#[test]
fn text_of_a_file() {
    let out = run_src(
        "text",
        &[("map.txt", "##\n#ž\"\\{0}\n".as_bytes()), ("empty.txt", b""), ("ends.txt", b"a\r\nb\n")],
        r##"
const string MAP = includeStr("map.txt");
static string S = includeStr("map.txt",);

void fn main() {
    print("[{0}]", MAP);
    print("{0} {1}", MAP.len(), includeStr("empty.txt").len());
    print(" {0} {1}", S == MAP, MAP.startsWith("#"));
    here := includeStr("map.txt");
    const string LOCAL = includeStr("map.txt");
    print(" {0}", here == LOCAL);
    const string ENDS = includeStr("ends.txt");
    print(" {0} {1}", ENDS.len(), ENDS == "a\r\nb\n");
}
"##,
    );
    assert_eq!(out, "[##\n#ž\"\\{0}\n]12 0 true true true 5 true");
}

#[test]
fn bytes_of_a_file() {
    let out = run_src(
        "bytes",
        &[("logo.bin", &[0, 255, 34, 92, 10, 200]), ("none.bin", b"")],
        r#"
const u8[] LOGO = includeBytes("logo.bin");
static u8[] KEPT = includeBytes("logo.bin");

usize fn sum(u8[] data) {
    mut usize s = 0;
    foreach (b in data) { s += (usize)b; }
    return s;
}

&'static u8[] fn logo() { return LOGO; }
&'static u8[] fn kept() { return KEPT; }

struct Image { &'a u8[] data; }

void fn main() {
    print("{0} {1} {2} {3}", LOGO, LOGO.len, LOGO[1], LOGO[$]);
    print(" {0} {1}", sum(LOGO), sum(includeBytes("logo.bin")));
    here := includeBytes("logo.bin");
    print(" {0} {1}", here[1..2], includeBytes("logo.bin")[2]);
    print(" {0} {1}", LOGO[1..2], KEPT[0..1]);
    print(" {0} {1} {2}", logo().len, kept().len, includeBytes("none.bin").len);
    const u8[] LOCAL = includeBytes("logo.bin");
    print(" {0} {1}", LOCAL.len, LOCAL == KEPT);
    s := here[2..3];
    k := own Image { data = s };
    print(" {0}", k.data);
    i := own Image { data = LOGO };
    j := own Image { data = includeBytes("logo.bin") };
    print(" {0} {1}", i.data.len, j.data[5]);
}
"#,
    );
    assert_eq!(out, "[0, 255, 34, 92, 10, 200] 6 255 200 591 591 [255, 34] 34 [255, 34] [0, 255] 6 6 0 6 true [34, 92] 6 200");
}

/// The path starts at the file that contains the call, not at the main file or the current folder.
#[test]
fn path_starts_at_the_source_file() {
    let out = run_src(
        "paths",
        &[
            ("name.txt", b"outer"),
            ("game/name.txt", b"inner"),
            ("game/level.fl", b"pub const string NAME = includeStr(\"name.txt\");\npub const string UP = includeStr(\"../name.txt\");\npub const u8[] RAW = includeBytes(\"name.txt\");\n"),
        ],
        r#"
use game::level;
void fn main() { print("{0} {1} {2} {3}", includeStr("name.txt"), level::NAME, level::UP, level::RAW.len); }
"#,
    );
    assert_eq!(out, "outer inner outer 5");
}

#[test]
fn a_literal_everywhere() {
    // A format text and the text of a `const` parameter may come from a file too, like in Rust.
    let out = run_src("format", &[("t.txt", b"<{0}>")], "void fn main() { print(includeStr(\"t.txt\"), 5); }");
    assert_eq!(out, "<5>");
}

#[test]
fn wrong_uses() {
    let e = errors("missing", &[], "const string M = includeStr(\"maps/none.txt\");\nvoid fn main() { }");
    assert!(e.contains("cannot read the file `maps/none.txt`"), "{e}");
    assert!(e.contains("main.fl:1:29"), "{e}");
    let e = errors("missing_bytes", &[], "void fn main() { x := includeBytes(\"none.bin\"); }");
    assert!(e.contains("cannot read the file `none.bin`"), "{e}");
    let e = errors("variable", &[("a.txt", b"a")], "void fn main() { p := \"a.txt\"; x := includeStr(p); }");
    assert!(e.contains("`includeStr` needs one path written out in quotes"), "{e}");
    let e = errors("constant", &[("a.txt", b"a")], "const string P = \"a.txt\";\nvoid fn main() { x := includeBytes(P); }");
    assert!(e.contains("`includeBytes` needs one path written out in quotes"), "{e}");
    for args in ["", "\"a.txt\", \"a.txt\"", "includeStr(\"a.txt\")", "(\"a.txt\")"] {
        let e = errors("args", &[("a.txt", b"a")], &format!("void fn main() {{ x := includeStr({args}); }}"));
        assert!(e.contains("needs one path written out in quotes"), "{args}: {e}");
    }
    let e = errors("no_call", &[], "void fn main() { x := includeStr; }");
    assert!(e.contains("`includeStr` needs the path of a file"), "{e}");
    let e = errors("not_text", &[("a.bin", &[65, 255])], "void fn main() { x := includeStr(\"a.bin\"); }");
    assert!(e.contains("the file `a.bin` is not a UTF-8 text"), "{e}");
    let e = errors("write", &[("a.bin", b"ab")], "const u8[] A = includeBytes(\"a.bin\");\nvoid fn main() { A[0] = 1; }");
    assert!(e.contains("is a `const`"), "{e}");
    let e = errors("write_here", &[("a.bin", b"ab")], "void fn main() { mut a := includeBytes(\"a.bin\"); a[0] = 1; }");
    assert!(e.contains("cannot write through `a`: it is a borrow only for reading (`&u8[2]`)"), "{e}");
    let e = errors("length", &[("a.bin", b"abc")], "const &u8[2] A = includeBytes(\"a.bin\");\nvoid fn main() { }");
    assert!(e.contains("expected `&u8[2]`, found `&u8[3]`"), "{e}");
}

/// A changed file is compiled in again, although no source file changed.
#[test]
fn changed_file_is_built_again() {
    if !has_clang() {
        return;
    }
    let dir = folder("cache");
    std::fs::write(dir.join("data.fl"), "pub const string TEXT = includeStr(\"t.txt\");\npub static u8[] RAW = includeBytes(\"t.bin\");\n").unwrap();
    std::fs::write(dir.join("main.fl"), "use data;\nvoid fn main() { print(\"{0} {1}\", data::TEXT, data::RAW); }").unwrap();
    let write = |t: &str, b: &[u8]| {
        std::fs::write(dir.join("t.txt"), t).unwrap();
        std::fs::write(dir.join("t.bin"), b).unwrap();
    };
    let run = || {
        let (ok, out, err) = flint(&["run"], &dir);
        assert!(ok, "{err}");
        out
    };
    let build = || {
        let (ok, out, err) = flint(&["build"], &dir);
        assert!(ok, "{err}");
        out
    };
    write("one", &[1]);
    assert_eq!(run(), "one [1]");
    assert!(build().contains("compiled: -;"));
    write("two", &[1]);
    assert!(build().contains("compiled: data;"));
    assert_eq!(run(), "two [1]");
    write("two", &[2]);
    assert!(build().contains("compiled: data;"));
    assert_eq!(run(), "two [2]");
    write("longer", &[3, 4]);
    assert_eq!(run(), "longer [3, 4]");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `const T[]` and `static T[]` work with any array, not only with a file.
#[test]
fn global_slices() {
    let out = run_src(
        "slices",
        &[("data.fl", b"pub const i32[3] FAR = [7, 8, 9];\npub const i32[] LENT = FAR;\npub static i32[2] FAR2 = [1, 1];\npub const u8[] LIT = [1, 2];\npub const &i32[2] REF = &[3, 4];\npub static u8[] AMP = &[5];\n")],
        r#"
use data;
const u8[] A = [1, 2, 3];
static i32[] S = [4, 5];
const i32[2] FIXED = [6, 7];
const i32[] B = FIXED;
const i32[] C = B;
const i32[] D = data::FAR;
const f32[] ZERO = [0.5; 3];
const &i32[2] FAR_REF = &data::FAR2;
const string[] NAMES = ["a", "bc"];
const i32[][2] ROWS = [[1, 2], [3, 4]];
const u8[] NONE = [];
const i32 N = 2;
const i32[] SUMS = [N + 1, two()];
const i32[] CALLED = pair();
static i32[] PART = S;

const i32 fn two() { return 2; }
const i32[2] fn pair() { return [two(), 9]; }
i32 fn sum(i32[] v) { mut s := 0; foreach (x in v) { s += x; } return s; }
&'static u8[] fn a() { return A; }
&'static i32[] fn far() { return S; }

void fn main() {
    print("{0} {1} {2} {3} {4} {5}", A, S, B, C, D, ZERO);
    print(" {0} {1} {2} {3} {4} {5}", NAMES, ROWS[1][0], NONE.len, SUMS, CALLED, PART);
    print(" {0} {1} {2} {3}", sum(S), sum(B), sum(data::LENT), sum([1, 2]));
    print(" {0} {1}", a()[2], far()[0..0]);
    x := A;
    y := S;
    print(" {0} {1}", x[$], y.len);
    print(" {0} {1} {2} {3}", data::LIT, data::REF, data::AMP, FAR_REF);
}
"#,
    );
    assert_eq!(out, "[1, 2, 3] [4, 5] [6, 7] [6, 7] [7, 8, 9] [0.5, 0.5, 0.5] [a, bc] 3 0 [3, 2] [2, 9] [4, 5] 9 13 24 3 3 [4] 3 2 [1, 2] [3, 4] [5] [1, 1]");
    let out = run_src(
        "local_slices",
        &[("a.bin", b"ab")],
        r#"
const i32 N = 4;
&'static i32[] fn lit() { const i32 K = 7; const i32[] D = [1, K, N]; return D; }
&'static i32[] fn named() { const i32[2] A = [5, 6]; const i32[] D = A; const i32[] E = D; return E; }
&'static u8[] fn file() { const u8[] D = includeBytes("a.bin"); return D; }
&'static u8[] fn direct() { return includeBytes("a.bin"); }
void fn main() {
    a := lit();
    b := named();
    print("{0} {1} {2} {3} {4}", lit(), a, b, file(), direct());
}
"#,
    );
    assert_eq!(out, "[1, 7, 4] [1, 7, 4] [5, 6] [97, 98] [97, 98]");
    // A new array lent to a function would end before the program does.
    let e = errors("ends", &[], "const i32[] fn same(i32[] v) { return v; }\nconst i32[] A = same([1, 2]);\nvoid fn main() { }");
    assert!(e.contains("cannot borrow this new value"), "{e}");
    let e = errors("mut_slice", &[], "static mut u8[] A = [1];\nvoid fn main() { }");
    assert!(e.contains("a `static mut` cannot be a slice"), "{e}");
    let e = errors("change", &[], "const u8[] A = [1];\nstatic u8[] S = [1];\nvoid fn main() { A[0] = 2; S[0] = 2; }");
    assert!(e.contains("`A` is a `const`") && e.contains("the global `S` is not `mut`"), "{e}");
    let e = errors("type", &[], "const u8[] A = [1, 300];\nvoid fn main() { }");
    assert!(e.contains("300"), "{e}");
}

/// `includeBytes` is a borrow of an array with its length (Rust's `&'static [u8; N]`), and
/// such a borrow fits where a slice is expected, whatever made it.
#[test]
fn bytes_know_their_length() {
    let out = run_src(
        "length",
        &[("x.bin", b"ab\xff")],
        r#"
const &u8[3] LOGO = includeBytes("x.bin");
static &u8[3] KEPT = includeBytes("x.bin");
const u8[] SAME = LOGO;
struct Fixed { &'a u8[3] d; }
struct Open { &'a u8[] d; }
void fn fixed(&u8[3] a) { print("{0} ", a.len); }
usize fn known<usize N>(&u8[N] a) { return N; }
void fn open(u8[] a) { print("{0} ", a.len); }
&'static u8[] fn slice() { return includeBytes("x.bin"); }
&'static u8[3] fn array() { return includeBytes("x.bin"); }
u8[] fn lent(&u8[3] a) { return a; }
own Open fn opened(&u8[3] a) { return Open { d = a }; }
void fn main() {
    x := includeBytes("x.bin");
    u8[] z = x;
    fixed(x); fixed(LOGO); fixed(KEPT); fixed(includeBytes("x.bin"));
    open(x); open(LOGO); open(z); open(SAME); open(includeBytes("x.bin")); open(&[1, 2]);
    print("{0} {1} {2}", known(x), x == LOGO, *x == *KEPT);
    foreach (b in x) { print(" {0}", b); }
    u8[3] copy1 = *includeBytes("x.bin");
    mut u8[3] change = copy1;
    change[0] = 1;
    print(" {0} {1} {2} {3} {4}", copy1, change, slice(), array(), lent(x));
    f := own Fixed { d = x };
    o := own Open { d = x };
    p := own Open { d = &[7, 8] };
    print(" {0} {1} {2} {3}", f.d, o.d, p.d, opened(x).d);
}
"#,
    );
    assert_eq!(out, "3 3 3 3 3 3 3 3 3 2 3 true true 97 98 255 [97, 98, 255] [1, 98, 255] [97, 98, 255] [97, 98, 255] [97, 98, 255] [97, 98, 255] [97, 98, 255] [7, 8] [97, 98, 255]");
}

/// `const &T A = &value;` keeps the value for the whole program, as in Rust.
#[test]
fn global_borrows() {
    let out = run_src(
        "borrows",
        &[],
        r#"
struct P { i32 x; string n; }
const i32 fn two() { return 2; }
const own P fn make() { return P { x = 3, n = "q" }; }
static i32 G = 9;
static P S = P { x = 7, n = "s" };
const &i32 NUMBER = &5;
const &i32 CALLED = &two();
const &i32 OTHER = &G;
const &i32 PART = &S.x;
const &P NEW = &P { x = 1, n = "z" };
const &P MADE = &make();
const &i32[] OPEN = &[1, 2, 3];
const (&i32, i32) PAIR = (&8, 6);
&'static i32 fn get() { return CALLED; }
void fn main() {
    print("{0} {1} {2} {3} {4} {5} {6} {7}", *NUMBER, *CALLED, *OTHER, *PART, NEW.n, MADE.x, OPEN, *PAIR.0);
    const &i32[2] HERE = &[two(), 4];
    const i32[] SLICE = HERE;
    print(" {0} {1} {2}", HERE, SLICE, *get());
}
"#,
    );
    assert_eq!(out, "5 2 9 7 z 3 [1, 2, 3] 8 [2, 4] [2, 4] 2");
    let e = errors("borrow_mut", &[], "static mut i32 G = 1;\nconst &i32 C = &G;\nvoid fn main() { }");
    assert!(e.contains("cannot take `&G`"), "{e}");
    let e = errors("write_through", &[], "const &u8[2] E = &[1, 2];\nvoid fn main() { E[0] = 1; }");
    assert!(e.contains("cannot write through `E`"), "{e}");
    let e = errors("ends_first", &[], "&'static u8[] fn f() { u8[2] a = [1, 2]; return &a; }\nvoid fn main() { }");
    assert!(e.contains("cannot return a borrow of the local variable `a`"), "{e}");
    let e = errors("temporary", &[], "u8[2] fn mk() { return [1, 2]; }\nvoid fn main() { u8[] q = &mk(); print(\"{0}\", q); }");
    assert!(e.contains("this temporary value ends at the end of the statement"), "{e}");
    let e = errors("kept_in_field", &[], "struct O { &'a u8[] d; }\nvoid fn main() { mut u8[2] a = [1, 2]; o := own O { d = &a }; a[0] = 5; print(\"{0}\", o.d); }");
    assert!(e.contains("cannot change `a` because it is borrowed"), "{e}");
    let e = errors("still_lent", &[], "void fn main() { mut u8[2] a = [1, 2]; &u8[2] r = &a; u8[] w = r; a[1] = 3; print(\"{0}\", w); }");
    assert!(e.contains("cannot change `a` because it is borrowed"), "{e}");
}

/// What a `const` slice or a `const &T` borrows is stored once, so it has an address.
#[test]
fn address_behind_a_const() {
    let dir = folder("address");
    std::fs::write(dir.join("a.bin"), b"abc").unwrap();
    std::fs::write(dir.join("icons.fl"), "pub const u8[] FAR = [7, 8, 9];\npub bool fn same(*const u8 p) { return p == &FAR[0]; }\n").unwrap();
    std::fs::write(
        dir.join("main.fl"),
        r#"use icons;
struct P { i32 x; i32 y; }
struct S { &'static u8[] data; i32 n; }
struct Holder { &'static u8 b; }
const u8[] ICON = includeBytes("a.bin");
const P[] PS = [P { x = 1, y = 2 }, P { x = 3, y = 4 }];
const &i32[3] A = &[1, 2, 3];
const &P B = &P { x = 4, y = 5 };
const S C = S { data = &[5, 6], n = 1 };
const &'static u8 Z = &ICON[1];
&'static u8 fn first() { return &ICON[0]; }
own Holder fn hold() { return Holder { b = &ICON[2] }; }
i32 fn look(&i32 x) { return *x; }
void fn main() {
    *const u8 p = &ICON[0];
    *const u8 q = &raw const ICON[1];
    unsafe { println("{0} {1} {2}", *p, *(p + 2), *q); }
    h := own hold();
    println("{0} {1} {2}", *first(), *Z, *h.b);
    *const P s = &PS[1];
    *const i32 a = &A[2];
    *const i32 b = &B.x;
    *const u8 c = &C.data[1];
    unsafe { println("{0} {1} {2} {3}", (*s).y, *a, *b, *c); }
    println("{0} {1} {2}", look(&PS[0].y), look(&A[0]), look(&B.y));
    const u8[] LOCAL = [4, 5];
    println("{0}", *&LOCAL[1]);
    println("{0} {1}", *&icons::FAR[2], icons::same(&icons::FAR[0]));
}
"#,
    )
    .unwrap();
    assert_eq!(run_both(&dir), "97 99 98\n97 98 99\n4 3 4 6\n2 1 5\n5\n9 true\n");
    let bad = |line: &str| errors("address_bad", &[], &format!("const u8[] A = [1];\nconst u8[2] ARR = [1, 2];\nvoid fn main() {{ {line} }}"));
    // The `const` never changes, and an array in it is put in at every use.
    assert!(bad("p := &mut A[0];").contains("`A` is a `const`"));
    assert!(bad("*mut u8 p = &mut A[0];").contains("`A` is a `const`"));
    assert!(bad("*const u8 p = &ARR[0];").contains("`ARR` is a `const`, so it has no address"));
}
