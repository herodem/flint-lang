//! `mem::sizeOf<T>()`, Rust's `mem::size_of`: the size of a type on the target of the
//! build, also in constants and in generic code.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_size_of_test_{}_{n}.fl", std::process::id()));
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

/// The first error of the program.
fn error(src: &str) -> String {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "no error in:\n{src}");
    err
}

/// All kinds of types, constants of types, generic code. The interpreter and the native
/// program must agree.
#[test]
fn sizes_of_all_kinds_of_types() {
    let src = r#"use std::mem;
use std::heap::{Box, List, String};
use std::mem::MaybeUninit;
struct Jan { u8 a; i32 b; u16 c; }
#[packed] struct Tight { u8 a; i32 b; }
#[align(64)] struct Wide { u8 a; }
struct Empty { }
struct Pair<A, B> { A a; B b; }
struct Buf<T, usize N> { T[N] items; bool full; }
struct Look<'a> { &'a Jan jan; string<'a> name; }
union Num { u8 a; i64 b; u8[12] c; }
enum Color { Red, Green }
enum Small : u8 { A, B }
enum Shape { None, Circle(f64), Rect { u8 w, i128 h } }
trait Item2 { type Out; }
impl Item2 for i32 { type Out = u16; }
struct OutOf<T> where T : Item2 { T a; T::Out b; }
type Alias = Pair<u8, u64>;

const usize JAN = mem::sizeOf<Jan>();
const usize TWICE = mem::sizeOf<Pair<u8, i128>>() * 2 + 1;
static usize BUF = mem::sizeOf<Buf<u16, 5>>();
const usize fn words<T>() { return (mem::sizeOf<T>() + 7) / 8; }
const usize W = words<Shape>();
impl<T, usize N> Buf<T, N> {
    pub const usize BYTES = mem::sizeOf<T>() * N;
    usize fn elem(this) { return mem::sizeOf<T>(); }
    usize fn all(this) { return mem::sizeOf<Buf<T, N>>(); }
    usize fn own2() { return mem::sizeOf<Pair<T, u8>>(); }
}
trait Sized2 { const usize SIZE = mem::sizeOf<Self>(); usize fn mine(this) { return mem::sizeOf<Self>(); } }
impl Sized2 for Jan { }
impl Sized2 for i16 { }
usize fn of<T>(T x) { return mem::sizeOf<T>(); }
usize fn list<T>() { return mem::sizeOf<Option<T>>() + words<T[3]>() * 1000; }
usize fn packed<T>() where T : Sized2 { return T::SIZE; }

void fn main() {
    println("{0} {1} {2} {3}", JAN, TWICE, BUF, W);
    println("{0} {1} {2} {3}", mem::sizeOf<u8>(), mem::sizeOf<i128>(), mem::sizeOf<bool>(), mem::sizeOf<char>());
    println("{0} {1} {2} {3}", mem::sizeOf<usize>(), mem::sizeOf<f32>(), mem::sizeOf<f64>(), mem::sizeOf<void>());
    println("{0} {1} {2}", mem::sizeOf<Tight>(), mem::sizeOf<Wide>(), mem::sizeOf<Empty>());
    println("{0} {1} {2}", mem::sizeOf<string>(), mem::sizeOf<&u8[]>(), mem::sizeOf<String>());
    println("{0} {1} {2}", mem::sizeOf<Box<Jan>>(), mem::sizeOf<List<Jan>>(), mem::sizeOf<Look>());
    println("{0} {1} {2} {3}", mem::sizeOf<*const Jan>(), mem::sizeOf<*mut u8>(), mem::sizeOf<&Jan>(), mem::sizeOf<&u8[]>());
    println("{0} {1} {2}", mem::sizeOf<(*mut i32)[3]>(), mem::sizeOf<*mut i32[3]>(), mem::sizeOf<i32[2][3]>());
    println("{0} {1} {2} {3}", mem::sizeOf<Num>(), mem::sizeOf<Color>(), mem::sizeOf<Small>(), mem::sizeOf<Shape>());
    println("{0} {1} {2}", mem::sizeOf<(u8, i64)>(), mem::sizeOf<Result<u8, string>>(), mem::sizeOf<Result<void, i32>>());
    println("{0} {1} {2}", mem::sizeOf<Option<u8>>(), mem::sizeOf<Option<Box<i32>>>(), mem::sizeOf<MaybeUninit<Jan[4]>>());
    println("{0} {1}", mem::sizeOf<i32 fn(i32)>(), mem::sizeOf<Alias>());
    println("{0}", mem::sizeOf<OutOf<i32>>());
    b := own Buf<u16, 5> { items = [0; 5], full = false };
    println("{0} {1} {2} {3}", b.elem(), b.all(), Buf<u16, 5>::own2(), Buf<u16, 5>::BYTES);
    j := own Jan { a = 1, b = 2, c = 3 };
    i16 s = 5;
    println("{0} {1} {2} {3}", j.mine(), s.mine(), Jan::SIZE, packed<i16>());
    println("{0} {1} {2} {3}", of(j), of(s), of("x"), of((1, s)));
    println("{0} {1}", list<u8>(), list<Jan>());
    println("{0}", of(&j));
    more();
}
void fn more() {
    println("{0} {1} {2}", i16::SIZE, Buf<u8, 3>::BYTES, Buf<u16, 5>::BYTES);
}
"#;
    assert_eq!(run_both(src), "12 65 12 6\n1 16 1 4\n8 4 8 0\n5 64 0\n16 16 24\n8 24 24\n8 8 8 16\n24 8 24\n16 4 1 48\n16 24 8\n8 16 48\n8 16\n8\n2 12 4 10\n12 2 12 2\n12 2 16 8\n1008 5016\n8\n2 3 10\n");
}

/// The type comes through methods, closures, packs and borrows kept in an `Option`.
#[test]
fn types_known_only_at_the_call() {
    let src = r#"use std::mem;
use std::heap::{Box, List, String};
struct P { i64 a; u8 b; }
struct R<T> { *mut T p; usize n; }
impl<T> R<T> {
    pub own R<T> fn new() { return R { p = (*mut T)0x10, n = 3 }; }
    usize fn bytes(this) { return this.n * mem::sizeOf<T>(); }
    usize fn both(this) { return this.bytes() + 1; }
}
usize fn through<T>(R<T> r) { return r.both(); }
usize fn size<T>(T x) { return mem::sizeOf<T>(); }
usize fn small<T>() { const { if (mem::sizeOf<u16>() > 2) { panic("big"); } } return 1; }
struct Hold<F> { F f; }
usize fn pack<Args...>(Args... args) { mut usize n = 0; foreach (a in args) { n += size(a); } return n; }
void fn main() {
    r := own R<P>::new();
    println("{0} {1} {2}", r.bytes(), r.both(), through(r));
    println("{0}", small<u8>());
    k := 5; q := 7;
    println("{0}", pack(1, 2.0, "x", 'c'));
    mut l := own List<P>::new();
    l.push(own P { a = 1, b = 2 });
    println("{0}", size(l.get(0)));
    println("{0} {1}", size(l), size(&l));
    println("{0}", size(own Box::new(own P { a = 1, b = 2 })));
    f := i32 fn(i32 x) => x + k + q;
    println("{0}", size(f));
}
"#;
    assert_eq!(run_both(src), "48 49 49\n1\n32\n16\n24 8\n8\n16\n");
}

/// A collection of the program's own can count its bytes: nothing here is only for std.
#[test]
fn the_size_is_the_distance_of_neighbours() {
    let src = r#"use std::mem;
struct Cell { u8 a; i64 b; u16 c; }
void fn main() {
    Cell[2] cells = own [Cell { a = 1, b = 2, c = 3 }, Cell { a = 4, b = 5, c = 6 }];
    p := &raw const cells[0];
    q := &raw const cells[1];
    println("{0}", (usize)q - (usize)p == mem::sizeOf<Cell>());
}"#;
    if has_clang() {
        assert_eq!(run_native(src), "true\n");
    }
}

/// The size belongs to the target, not to the computer that compiles, also in a
/// `const`. In a `#![noStd]` program its value is data: no code runs before the start.
#[test]
fn sizes_for_a_chip() {
    if !has_clang() {
        return;
    }
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_size_of_chip_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, r#"#![noStd]
#![noMain]
use std::mem;
struct Head { u8 kind; *const u8 data; i64 at; }
const usize PTR = mem::sizeOf<*const u8>();
const usize HEAD = mem::sizeOf<Head>();
static usize STR = mem::sizeOf<string>();
trait Reg { const usize BYTES = mem::sizeOf<Self>(); }
impl Reg for Head { }
impl Reg for u16 { }
#[panicHandler] void fn onPanic(PanicInfo info) { while (true) { } }
#[unsafe(export)] extern "C" usize fn a() { return PTR; }
#[unsafe(export)] extern "C" usize fn b() { return HEAD; }
#[unsafe(export)] extern "C" usize fn c() { return STR; }
#[unsafe(export)] extern "C" usize fn d() { return mem::sizeOf<Head>(); }
#[unsafe(export)] extern "C" usize fn e() { return Head::BYTES + u16::BYTES; }
#[unsafe(export)] extern "C" usize fn f() { return mem::sizeOf<i128>() + mem::sizeOf<(u8, i128)>() * 100; }
"#).unwrap();
    let build = |target: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(["build", &format!("--target={target}")]).arg(&file).output().unwrap();
        let ll = std::fs::read_to_string(dir.join("build").join(target).join("main.ll")).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
        let value = |name: &str| {
            let line = ll.lines().find(|l| l.starts_with('@') && l.split(" = ").next().unwrap().contains(name)).unwrap_or_else(|| panic!("no `{name}` in:\n{ll}"));
            line.rsplit(' ').next().unwrap().parse::<u64>().unwrap()
        };
        ["PTR", "HEAD", "STR", "Head::BYTES", "u16::BYTES"].map(value)
    };
    assert_eq!(build("riscv32-unknown-none-elf"), [4, 16, 16, 16, 2]);
    assert_eq!(build("armv7-none-eabi"), [4, 16, 16, 16, 2]);
    assert_eq!(build("x86_64-unknown-none-elf"), [8, 24, 16, 24, 2]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mistakes() {
    let err = error("use std::mem;\nvoid fn main() { println(\"{0}\", mem::sizeOf()); }");
    assert!(err.contains("`T`"), "{err}");
    let err = error("use std::mem;\nvoid fn main() { i32 n = mem::sizeOf<u8>(); }");
    assert!(err.contains("usize"), "{err}");
}
