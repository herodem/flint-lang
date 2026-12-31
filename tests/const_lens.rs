//! Lengths of arrays computed when compiling, as in Rust: results of `const fn`s
//! (`[0; seats(5)]`, also through a constant) and expressions in types (`i32[MAX * 2]`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_const_lens_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

fn has_clang() -> bool {
    Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok()
}

fn run_native(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "native program failed:\n{err}\n{out}");
    assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}\n{out}");
    if has_clang() {
        assert_eq!(run_native(src), out, "native output differs");
    }
    out
}

/// Every part is found in the errors of the program.
fn check_err(src: &str, parts: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "no error in:\n{src}");
    for p in parts {
        assert!(err.contains(p), "expected `{p}` in:\n{err}");
    }
}

const SEATS: &str = "const i32 fn seats(i32 rows) { return rows * 6; }\n";

#[test]
fn result_of_a_const_fn() {
    let out = run_both(
        r#"
const i32 fn seats(i32 rows) { return rows * 6; }
const usize fn fact(usize n) { return n <= 1 ? 1 : n * fact(n - 1); }
const i32 TOTAL = seats(5);
const i32 MORE = TOTAL + 1;
usize fn size(i32[TOTAL] a) { return a.len; }
i32[seats(1)] fn row(i32 v) { return [v; seats(1)]; }
usize fn count<T, usize N>(T[N] a) { return N; }
void fn main() {
    a := [0; seats(5)];
    i32[TOTAL] b = [0; TOTAL];
    i32[seats(5)] c = b;
    println("{0} {1} {2} {3}", a.len, b.len, c.len, size(a));
    const i32 N = seats(3);
    const i32 M = N + 1;
    i32[M] d = [0; N + 1];
    println("{0} {1} {2}", d.len, [0; MORE].len, row(7)[5]);
    println("{0}", count([0; fact(4)]));
    i32[2][seats(1)] e = [[0; 6]; 2];
    println("{0} {1} {2}", e.len, e[0].len, [0; 2, seats(1)][1].len);
}
"#,
    );
    assert_eq!(out, "30 30 30 30\n19 31 7\n24\n2 6 6\n");
}

#[test]
fn expressions_in_types() {
    let out = run_both(
        r#"
use std::mem;
use std::heapless::List;
const i32 fn seats(i32 rows) { return rows * 6; }
const usize MAX = 4;
const usize ROOM = (usize)seats(2);
const i32[3] SIZES = [2, 4, 8];
type Row = i32[seats(1)];
type Len = usize;
const Len LONG = 7;
copy struct P { i32 x; i32 y; }
const i32 fn area(P p) { return p.x * p.y; }
struct Hall { i32[seats(2)] rows; u8[MAX * 2] pad; }
enum Msg { Text(u8[seats(1) + 1]), Quit }
usize fn sum(i32[MAX - 1] a, &i32[MAX * 2] b) { return a.len + b.len; }
void fn main() {
    i32[MAX * 2] a = [0; 8];
    mut i32[2][MAX * 2] b = [[0; 8]; 2];
    b[MAX - 3][MAX + 1] = 5;
    println("{0} {1} {2}", a.len, b[1][5], sum([1, 2, 3], &a));
    h := own Hall { rows = [1; 12], pad = [0; 8] };
    println("{0} {1}", h.rows.len, h.pad.len);
    match (Msg::Text([1; 7])) { Text(t) => { println("{0}", t.len); } Quit => { } }
    Row r = [3; 6];
    i32[LONG] l = [0; LONG];
    println("{0} {1}", r.len, l.len);
    i32[SIZES[2]] s = [0; SIZES[2]];
    i32[area(P { x = 3, y = 4 })] p = [0; 12];
    println("{0} {1} {2}", s.len, p.len, [0; 1 << MAX].len);
    println("{0} {1}", mem::sizeOf<i32[MAX * 2]>(), [0; mem::sizeOf<P>()].len);
    mut List<u8, ROOM> list = own List::new();
    println("{0}", list.capacity());
    (u8[MAX * 2], i32) t = ([1; 8], 2);
    println("{0}", t.0.len);
}
"#,
    );
    assert_eq!(out, "8 5 11\n12 8\n7\n6 7\n8 12 16\n32 8\n12\n8\n");
}

#[test]
fn constants_and_functions_of_types() {
    let out = run_both(
        r#"
struct Buf { u8[Buf::size()] data; }
impl Buf {
    const usize SLOTS = Buf::size() / 2;
    const usize fn size() { return 16; }
    usize fn slots(this, i32[Buf::SLOTS] x) { return x.len; }
}
trait Shape { const usize SIDES; }
struct Square { i32 a; }
impl Shape for Square { const usize SIDES = 2 * Buf::size() / 8; }
#[derive(Debug, Equatable)]
struct Corners { i32[Square::SIDES + 1] at; }
void fn main() {
    b := own Buf { data = [9; Buf::size()] };
    println("{0} {1}", b.data.len, b.slots([2; Buf::SLOTS]));
    c := own Corners { at = [1; (Square as Shape)::SIDES + 1] };
    println("{0:?} {1}", c, c == c);
}
"#,
    );
    assert_eq!(out, "16 8\nCorners { at = [1, 1, 1, 1, 1] } true\n");
}

/// What the function uses from the standard library is there when it runs.
#[test]
fn functions_with_more_than_numbers() {
    let out = run_both(
        r#"
copy struct P { i32 x; }
impl P { const i32 fn twice(this) { return this.x * 2; } }
const usize fn each() { mut usize n = 0; foreach (i in 0..<5) { n += (usize)i; } return n; }
const usize fn some(Option<i32> o) { return match (o) { Some(v) => (usize)v, None => 1 }; }
const usize fn sum(i32[] s) { mut usize n = 0; foreach (x in s) { n += (usize)x; } return n; }
const usize fn words(string s) {
    mut usize n = 1;
    mut usize i = 0;
    unsafe { while (i < textLen(s)) { if (textByte(s, i) == b' ') { n++; } i++; } }
    return n;
}
void fn main() {
    println("{0} {1} {2}", [0; each()].len, [0; some(Some(9))].len, [0; some(None)].len);
    println("{0} {1} {2}", [0; sum([1, 2, 3])].len, [0; words("a b c")].len, [0; P { x = 4 }.twice()].len);
}
"#,
    );
    assert_eq!(out, "10 9 1\n6 3 8\n");
}

#[test]
fn a_length_that_needs_itself() {
    check_err(
        "const usize fn f() { a := [0; f()]; return a.len; }\nvoid fn main() { a := [0; f()]; }",
        &["the length of this array depends on itself", ".fl:1:31"],
    );
    check_err(
        "const usize A = f();\nconst usize fn f() { u8[A] x = [0; 3]; return x.len; }\nvoid fn main() { a := [0; A]; }",
        &["the length of this array depends on itself", ".fl:2:25"],
    );
    check_err(
        "const usize fn f() { u8[g()] x = [0; 3]; return x.len; }\nconst usize fn g() { u8[f()] x = [0; 3]; return x.len; }\nvoid fn main() { }",
        &["the length of this array depends on itself", ".fl:1:25", ".fl:2:25"],
    );
    check_err(
        "struct Buf { u8[Buf::size()] data; }\nimpl Buf { const usize fn size() { b := own Buf { data = [0; 4] }; return b.data.len; } }\nvoid fn main() { }",
        &["the length of this array depends on itself", "computing it needs a `Buf`"],
    );
}

#[test]
fn what_is_not_a_length() {
    let with = |main: &str| format!("{SEATS}void fn main() {{ {main} }}");
    check_err(&with("n := 3; i32[n + 1] a = [1];"), &["must be a whole number known when the program is compiled"]);
    check_err(&with("n := 3; a := [0; seats(n)];"), &["the count in `[value; count]` must be known when the program is compiled"]);
    check_err(&with("i32[seats(5)] a = [0; 29];"), &["expected `i32[30]`, found `i32[29]`"]);
    check_err(&with("i32[seats(-1)] a = [0];"), &["an array cannot have -6 elements"]);
    check_err(&with("a := [0; seats(2147483647)];"), &["the length of the array cannot be computed", "it is needed for this length"]);
    check_err(&with("i32[seats(\"x\")] a = [0];"), &["expected `i32`, found `string`"]);
    check_err("const f64 fn h() { return 2.0; }\nvoid fn main() { i32[h()] a = [1]; }", &["the length of an array is a whole number, but this is `f64`"]);
    check_err("i32 fn g() { return 4; }\nvoid fn main() { i32[g()] a = [1]; }", &["`g` is not a `const fn`, so it cannot be called in the length of an array"]);
    check_err("const i32 fn f() { panic(\"too many\"); return 1; }\nconst i32 T = f();\nvoid fn main() { i32[T] a = [1]; }", &["the value of `T` cannot be computed: too many"]);
    check_err("static i32 S = 5;\nvoid fn main() { i32[S + 1] a = [1]; }", &["must be a whole number known when the program is compiled"]);
    // As in Rust, a type parameter gives a length only alone.
    check_err("use std::mem;\nvoid fn k<T, usize N>(T[N] a) { b := [0; N * 2]; c := [0; mem::sizeOf<T>()]; }\nvoid fn main() { k([1]); }", &["from the type parameter `N`", "from the type parameter `T`"]);
}

/// The `[` of an attribute with a value, in front of a type, begins no length.
#[test]
fn attributes_before_a_type() {
    let out = run_both(
        r#"
use std::serde::Serialize;
use std::json;
#[derive(Serialize)]
struct P { i32 x; }
#[derive(Serialize)]
struct Q { #[serde(rename = "first")] P a; #[serde(rename = "second")] u8[2 * 1] b; }
#[proof(trusted)] void fn hello() { println("hello"); }
#[proof(trusted)] own P fn make() { return P { x = 1 }; }
#[proof(trusted)] #[trackCaller] P fn same(P p) { return p; }
impl P { #[proof(trusted)] void fn show(this) { println("{0}", this.x); } }
void fn main() {
    hello();
    p := own make();
    same(p).show();
    q := own Q { a = own p, b = [2; 1 + 1] };
    println("{0}", json::toString(q).unwrap());
}
"#,
    );
    assert_eq!(out, "hello\n1\n{\"first\":{\"x\":1},\"second\":[2,2]}\n");
    let (ok, out, err) = flint("test", "#[test] #[shouldPanic(expected = \"no\")] void fn a() { panic(\"no\"); }\n#[test]\n#[ignore = \"slow\"]\nvoid fn b() { }\nvoid fn main() { }\n");
    assert!(ok, "{out}\n{err}");
}
