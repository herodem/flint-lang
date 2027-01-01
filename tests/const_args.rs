//! Computed numbers among type arguments, as in Rust: `List<u8, { MAX * 2 }>`,
//! `List<u8, { seats(5) }>`; only a number and a name stand there directly.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colours, the file afterwards).
fn flint(cmd: &str, src: &str) -> (bool, String, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_const_args_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(&path).output().unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| {
        let t = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = t.split("\x1b[");
        let first = parts.next().unwrap_or("").to_string();
        parts.fold(first, |s, p| s + p.split_once('m').map_or("", |x| x.1))
    };
    (out.status.success(), text(&out.stdout), text(&out.stderr), after)
}

fn has_clang() -> bool {
    Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok()
}

const PROGRAM: &str = r#"
use std::heapless::List;
use std::mem;
const usize MAX = 12;
const usize MIN = 3;
const usize fn seats(usize r) { return r * 6; }
const usize TOTAL = seats(5);
const usize[3] SIZES = [4, 5, 6];
struct Bus { i32 x; i64 y; }
impl Bus { const usize SLOTS = 7; const usize fn rows() { return 9; } }
struct Buf<T, usize N> { T[N] d; }
impl<T, usize N> Buf<T, N> { pub usize fn n(this) { return N; } }
struct Two<usize A, usize B> { u8[A] a; u8[B] b; }
struct Pair<T, U> { T a; U b; }
usize fn count<usize N>() { return N; }
struct Holder { List<u8, { MAX * 2 + 1 }> l; Buf<i32, { seats(2) }> b; }
own List<u8, { MAX * 2 }> fn make() { return List<u8, { MAX * 2 }>::new(); }
usize fn cap(List<u8, 24> l) { return l.capacity(); }
usize fn keep<T, usize N>(Buf<T, { N }> b) { return b.n() + N; }
void fn main() {
    List<u8, { MAX * 2 }> a = own make();
    b := own List<u8, { seats(5) }>::new();
    c := own List<u8, { MAX > 10 ? 64 : 16 }>::new();
    d := own List<u8, { (MAX > 10 ? 64 : 16) }>::new();
    println("{0} {1} {2} {3}", cap(a), b.capacity(), c.capacity(), d.capacity());
    println("{0} {1} {2} {3}", count<{ MAX * 2 }>(), count<{ seats(3) }>(), count<{ MAX >> 1 }>(), count<{ SIZES[1] }>());
    println("{0} {1} {2}", count<{ mem::sizeOf<Bus>() * 2 }>(), count<{ Bus::SLOTS + 1 }>(), count<{ Bus::rows() }>());
    println("{0} {1} {2}", count<{ MAX < MIN ? 1 : 2 }>(), count<{ MAX >= MIN ? 1 : 2 }>(), count<{ MAX & 4 }>());
    e := own Two<{ MAX - 2 }, { MIN * 2 }> { a = [0; 10], b = [1; 6] };
    f := own Buf<u8, { MIN }> { d = [1, 2, 3] };
    g := own Pair<List<u8, { MAX * 2 }>, Buf<i32, { 1 + 1 }>> { a = own make(), b = Buf { d = [1, 2] } };
    println("{0} {1} {2} {3} {4}", e.a.len, e.b.len, keep(f), g.a.capacity(), g.b.n());
    const usize HALF = MAX / 2;
    h := own List<u8, HALF>::new();
    i := own List<u8, { HALF * 3 }>::new();
    j := own List<u8, TOTAL>::new();
    println("{0} {1} {2} {3}", h.capacity(), i.capacity(), j.capacity(), count<{ SIZES[MIN - 1] + 1 }>());
    x := MAX;
    println("{0}", x < MAX * 2 && MAX > (3));
}
"#;

#[test]
fn computed_arguments() {
    let wanted = "24 30 64 64\n24 18 6 5\n32 8 9\n2 1 4\n10 6 6 24 2\n6 18 30 7\ntrue\n";
    let (ok, out, err, _) = flint("run --interp", PROGRAM);
    assert!(ok, "{err}");
    assert_eq!(out, wanted);
    if has_clang() {
        let (ok, out, err, _) = flint("run", PROGRAM);
        assert!(ok, "{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(out, wanted);
    }
}

/// `max<..>` of the program's own names only: comparisons stay what they are.
#[test]
fn comparisons_stay() {
    let src = r#"
struct S { i32 size; }
struct W { i32 v; }
impl W { usize fn size<usize N, usize M>(this) { return N + M; } }
bool fn both(bool a, bool b) { return a && b; }
void fn main() {
    a := 1;
    b := 2;
    c := 5;
    d := 3;
    println("{0} {1} {2}", both(a < b, c > (d)), both(a < b * 2, c - 1 > d), a < b * 2 && c > d);
    if (a < b * 2) { println("{0}", (c >> 1) > d ? 1 : 2); }
    // (`size` is also a method with type parameters)
    size := 1;
    s := own S { size = 1 };
    w := own W { v = 1 };
    println("{0} {1} {2}", both(size < b * 2, c > (d)), size < b * 2 && c > (d), size < b + 1 && c > d);
    println("{0} {1}", both(s.size < b * 2, c > (d)), w.size<1, { 1 + 1 }>());
}
"#;
    let (ok, out, err, _) = flint("run --interp", src);
    assert!(ok, "{err}");
    assert_eq!(out, "true true true\n2\ntrue true true\ntrue 3\n");
}

#[test]
fn mistakes() {
    let head = "const usize MAX = 12;\nconst usize fn seats(usize r) { return r * 6; }\nstruct Buf<usize N> { u8[N] d; }\nusize fn count<usize N>() { return N; }\nvoid fn main() { }\n";
    let braces = "a computation among type arguments must stand in `{ }`";
    for (src, part) in [
        ("void fn f(Buf<MAX > 10 ? 64 : 16> b) { }", braces),
        ("void fn f(Buf<MAX * 2> b) { }", braces),
        ("void fn f() { Buf<MAX * 2> b = own Buf { d = [0; 24] }; }", braces),
        ("void fn f() { b := own Buf<MAX * 2> { d = [0; 24] }; }", braces),
        ("void fn f() { println(\"{0}\", count<MAX * 2>()); }", braces),
        ("void fn f() { println(\"{0}\", count<seats(2)>()); }", braces),
        ("struct S { Buf<seats(2)> b; }", braces),
        ("Buf<MAX + 1> fn f(Buf<13> b) { return b; }", braces),
        ("void fn f() { Buf<MAX >> 1> b = own Buf { d = [0; 6] }; }", braces),
        ("void fn f() { println(\"{0}\", count<MAX > MAX ? 64 : 16>()); }", braces),
        ("void fn f() { println(\"{0}\", count<MAX >> 1>()); }", braces),
        ("void fn f(Buf<{ MAX * 2; }> b) { }", "remove the `;`"),
        ("void fn f(Buf<{ x := 2; x }> b) { }", "only one computation can stand in `{ }`"),
        ("void fn f(Buf<{ MAX * }> b) { }", "found `}`"),
        ("void fn f(Buf<{ MAX - 20 }> b) { }", "-8 cannot be the value of `usize N`"),
        ("void fn f(Option<{ MAX * 2 }> b) { }", "expected a type, found the number `MAX * 2`"),
        ("void fn f<usize N>(Buf<{ N * 2 }> b) { }", "the value of `N` cannot be computed from the type parameter `N`"),
        ("void fn f() { n := 3; println(\"{0}\", count<{ n * 2 }>()); }", "the value of `N` must be a whole number known when the program is compiled"),
        ("void fn f(Buf<{ seats(MAX / 0) }> b) { }", "the value of `N` cannot be computed: division by zero"),
        ("usize fn g(usize x) { return x; }\nvoid fn f(Buf<{ g(2) }> b) { }", "`g` is not a `const fn`"),
        ("const usize fn h() { b := own Buf<{ h() }> { d = [1] }; return b.d.len; }", "the value of `N` depends on itself"),
        ("struct R { i32 v; }\nimpl R { T fn read<T, usize N>(this, T d) { return d; } }\nvoid fn f() { r := own R { v = 1 }; r.read<u8, MAX * 2>(1); }", braces),
        ("struct R { i32 v; }\nimpl R { usize fn size<usize N>(this) { return N; } }\nvoid fn f() { r := own R { v = 1 }; println(\"{0}\", r.size<MAX * 2>()); }", braces),
    ] {
        let (ok, _, err, _) = flint("check", &format!("{head}{src}\n"));
        assert!(!ok && err.contains(part), "expected `{part}` for\n{src}\n{err}");
    }
}

#[test]
fn formatted() {
    let (ok, _, err, after) = flint("fmt", PROGRAM);
    assert!(ok, "{err}");
    assert_eq!(after.trim(), PROGRAM.trim());
    let (_, _, _, after) = flint("fmt", "struct A<usize N> { u8[N] d; }\nvoid fn main(){\na:=own A<{M*2}>{d=[0;8]};b:=own A<{M>3?1:2}>{d=[0]};}\n");
    assert_eq!(after, "struct A<usize N> { u8[N] d; }\nvoid fn main() {\n    a := own A<{ M * 2 }> { d = [0; 8] };\n    b := own A<{ M > 3 ? 1 : 2 }> { d = [0] };\n}\n");
}
