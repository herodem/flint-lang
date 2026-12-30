//! Constants in `impl` and traits: `Player::MAX_HP`, `T::SIDES`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_assoc_consts_test_{}_{n}", std::process::id()));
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
    fails_files(&[("main.fl", src)], expected)
}

/// Every kind of value: numbers, text, arrays, slices, structs, enums; `Self`, default
/// values, generic types, lengths, a borrow of a constant.
#[test]
fn values_of_types_and_traits() {
    let out = run(r#"struct Player { i32 hp; string name; }
impl Player {
    const i32 MAX_HP = 100;
    const i32 HALF = Self::MAX_HP / 2;
    const usize SLOTS = 3;
    const string TITLE = "Sir";
    const i32[3] LEVELS = [1, 2, 3];
    const u8[] RAW = [7, 8, 9];
    const Player BASE = Player { hp = Self::HALF, name = Self::TITLE };
    const f64 RATIO = 0.5;
    own Player fn new() { return Player { hp = Self::MAX_HP, name = "Jan" }; }
    i32 fn left(this) { return Self::MAX_HP - this.hp; }
}
copy struct V { f32 x; f32 y; }
impl V { const V ZERO = V { x = 0.0, y = 0.0 }; const V ONE = Self { x = 1.0, y = 1.0 }; }
enum Color { Red, Green, Other(i32) }
impl Color { const Color DEFAULT = Color::Green; const Color ALT = Self::Other(5); const i32 COUNT = 3; }
trait Shape {
    const u32 SIDES;
    const u32 TWICE = Self::SIDES * 2;
    const string KIND = "shape";
    const f32 F = 1.5;
    const Self UNIT;
    u32 fn plus(this) { return Self::SIDES + 1; }
}
struct Sq { i32 a; }
impl Shape for Sq { const u32 SIDES = 4; const Sq UNIT = Sq { a = 1 }; }
impl Shape for V { const u32 SIDES = 0; const string KIND = "vec"; const V UNIT = Self::ONE; }
impl Shape for i32 { const u32 SIDES = 1; const u32 TWICE = 99; const i32 UNIT = 7; }
void fn show<T>() where T : Shape {
    println("{0} {1} {2} {3}", T::SIDES, T::TWICE, T::KIND, T::F);
    u := T::UNIT;
    println("{0}", u.plus());
}
struct Buf<T, usize N> { T[N] data; }
impl<T, usize N> Buf<T, N> where T : Copy {
    const usize SIZE = N * 2;
    const i32 PLAIN = 11;
    const string NAME = "buf";
    usize fn size(this) { return Self::SIZE; }
    i32 fn plain(this) { return Self::PLAIN; }
}
struct Grid { i32[Player::SLOTS] cells; }
type P = Player;
void fn main() {
    println("{0} {1} {2} {3}", Player::MAX_HP, Player::HALF, Player::TITLE, Player::RATIO);
    p := own Player::new();
    println("{0} {1}", p.hp, p.left());
    i32[Player::SLOTS] a = [0; Player::SLOTS];
    println("{0} {1} {2} {3}", a.len, Player::LEVELS[1], Player::LEVELS, Player::RAW);
    b := Player::BASE;
    println("{0} {1} {2}", b.hp, b.name, Player::BASE.hp);
    foreach (x in Player::LEVELS) { print("{0},", x); }
    foreach (x in Player::RAW) { println("{0}", x); }
    z := V::ONE; println("{0} {1}", z.x, V::ZERO.y);
    match (Color::DEFAULT) { Red => { println("red"); } Green => { println("green"); } _ => { println("other"); } }
    match (Color::ALT) { Other(n) => { println("other {0}", n); } _ => { println("?"); } }
    println("{0}", Color::COUNT);
    show<Sq>(); show<V>(); show<i32>();
    println("{0} {1} {2} {3}", Sq::TWICE, V::TWICE, i32::SIDES, i32::TWICE);
    println("{0} {1} {2}", Buf<u8, 4>::SIZE, Buf<u8, 4>::PLAIN, Buf<u8, 4>::NAME);
    q := own Buf<u8, 5> { data = [0; 5] };
    println("{0} {1}", q.size(), q.plain());
    println("{0}", P::MAX_HP);
    r := &Player::MAX_HP;
    println("{0}", *r + 1);
    const i32 LOC = Player::MAX_HP * 2;
    println("{0}", LOC);
}
"#);
    let expected = r#"100 50 Sir 0.5
100 0
3 2 [1, 2, 3] [7, 8, 9]
50 Sir 50
1,2,3,7
8
9
1 0
green
other 5
3
4 8 shape 1.5
5
0 0 vec 1.5
1
1 99 shape 1.5
2
8 0 1 99
8 11 buf
10 11
100
101
200
"#;
    assert_eq!(out, expected);
}

/// Constants across files, of generic traits, slices, tuples, arrays and every type
/// (`impl<T> Every for T`), and of an associated type (`T::Err::CODE`).
#[test]
fn modules_and_generic_traits() {
    let geo = r#"pub struct Body { pub i32 kg; }
impl Body {
    pub const usize MAX = 4;
    pub const Body SUN = Body { kg = Self::SECRET };
    const i32 SECRET = 9;
    pub const u8[] TAB = [1, 2, 3];
}
pub trait Unit {
    const string NAME;
    const i32 SCALE = 10;
    const i32 BIG = Self::SCALE * SCALE_BY;
}
const i32 SCALE_BY = 3;
impl Unit for Body { const string NAME = "kg"; }
pub struct Ring<T, usize N> { pub T[N] items; }
impl<T, usize N> Ring<T, N> where T : Copy { pub const usize CAP = N; pub const i32 ID = 5; const i32 HID = 6; }
"#;
    let main = r#"use geo;
use geo::{Body, Ring};
struct Mine { geo::Body b; }
impl geo::Unit for Mine { const string NAME = "mine"; const i32 SCALE = 2; }
trait Convert<T> { const i32 CODE; T fn conv(this); }
impl Convert<f64> for Mine { const i32 CODE = 64; f64 fn conv(this) { return 1.0; } }
impl Convert<i32> for Mine { const i32 CODE = 32; i32 fn conv(this) { return 1; } }
trait A { const i32 X; } trait B : A { const i32 Y = Self::X + 1; }
impl A for Mine { const i32 X = 1; } impl B for Mine { }
trait A2 { const i32 X; }
impl A2 for Mine { const i32 X = 100; }
trait HasErr { type Err; }
trait Coded { const i32 CODE; }
struct E1 { i32 z; }
impl Coded for E1 { const i32 CODE = 404; }
impl HasErr for Mine { type Err = E1; }
i32 fn errCode<T>() where T : HasErr where T::Err : Coded { return T::Err::CODE; }
i32 fn onlyA2<T>() where T : A2 { return T::X; }
i32 fn onlyB<T>() where T : B { return T::X + T::Y; }
trait Sum { const i32 S; const Option<i32> O = None; const (i32, string) TUP = (1, "x"); }
impl Sum for i32[] { const i32 S = 5; const Option<i32> O = Some(3); }
impl Sum for (i32, bool) { const i32 S = 6; }
impl<T, usize N> Sum for T[N] { const i32 S = 7; }
void fn sums<T>(T t) where T : Sum { println("{0} {1} {2}", T::S, T::O, T::TUP.1); }
trait Every { const usize SZ; const i32 K = 1; }
impl<T> Every for T { const usize SZ = 12; }
struct Buf<T> { T x; }
trait Tag { const i32 T1; }
enum Tree<T> { Leaf(T), Empty }
impl<T> Tree<T> { const i32 DEPTH = 3; const Tree<T> NIL = Tree<T>::Empty; }
i32 fn twice(i32 x) { return x * 2; }
const i32 fn ctwice(i32 x) { return x * 2; }
trait Op { const i32 F; const i32 V = ctwice(4); }
impl Op for Mine { const i32 F = 3; }
const i32 G = Mine::X2;
impl Mine { const i32 X2 = Self::X3 + 1; const i32 X3 = G2; }
const i32 G2 = 40;
i32 fn op<T>(i32 v) where T : Op { f := T::F; return f*v + T::V; }
const i32 fn cf<T>() where T : A2 { return T::X * 2; }
void fn main() {
    geo::Body[geo::Body::MAX] unused = own [Body::SUN, Body::SUN, Body::SUN, Body::SUN];
    i32[Body::MAX] q = [0; geo::Body::MAX];
    println("{0} {1} {2}", q.len, Body::SUN.kg, geo::Body::TAB[1]);
    println("{0} {1} {2} {3}", Body::NAME, Body::SCALE, Body::BIG, Mine::BIG);
    println("{0} {1} {2}", errCode<Mine>(), onlyA2<Mine>(), onlyB<Mine>());
    println("{0} {1}", Ring<i32, 6>::CAP, geo::Ring<i32, 6>::ID);
    i32[3] ar = [1,2,3];
    sums(ar); sums((1, true));
    println("{0} {1}", i32::SZ, Mine::K);
    match (Tree<i32>::NIL) { Leaf(x) => { println("leaf"); } Empty => { println("empty {0}", Tree<u8>::DEPTH); } }
    println("{0} {1} {2}", op<Mine>(5), G, cf<Mine>());
    f := i32 fn(i32 x) => x + Mine::Y;
    println("{0}", f(1));
}
"#;
    let expected = r#"4 9 2
kg 10 30 6
404 100 3
6 5
7 None x
6 None x
12 1
empty 3
23 41 200
3
"#;
    assert_eq!(run_files(&[("geo.fl", geo), ("main.fl", main)]), expected);
}

/// A default function of a trait, for an array of any length.
#[test]
fn native_default_functions_of_arrays() {
    let src = "trait Sum { i32 fn a(); Option<i32> fn o() { return None; } }\n\
        impl<T, usize N> Sum for T[N] { i32 fn a() { return 7; } }\n\
        void fn s<T>(T t) where T : Sum { println(\"{0} {1}\", T::a(), T::o()); }\n\
        void fn main() { i32[3] a = [1, 2, 3]; s(a); }\n";
    assert_eq!(run(src), "7 None\n");
}

#[test]
fn private_in_another_file() {
    let geo = "pub struct Body { pub i32 kg; }\nimpl Body { const i32 SECRET = 9; }\n";
    fails_files(&[("geo.fl", geo), ("main.fl", "use geo::Body;\nvoid fn main() { println(\"{0}\", Body::SECRET); }\n")], &["constant `SECRET` of `geo::Body` is private", "write `pub`"]);
}

const T1: &str = "trait T1 { const i32 A; const string B; const i32 C = 1; }\ntrait T2 { const i32 C = 2; }\nstruct P { i32 a; }\n";

fn bad(rest: &str, expected: &[&str]) {
    fails(&format!("{T1}{rest}\n"), expected);
}

#[test]
fn constants_of_an_impl_fit_the_trait() {
    bad("impl T1 for P { const i32 A = 1; }\nvoid fn main() { }", &["`impl T1` needs a value for the constant `B`", "add `const string B = ...;`"]);
    bad("impl T2 for P { const i32 Z = 1; }\nvoid fn main() { }", &["trait `T2` has no constant `Z`"]);
    bad("impl T2 for P { const string C = \"x\"; }\nvoid fn main() { }", &["the constant `C` has another type than in trait `T2`", "for `P` it must be `const i32 C`"]);
    bad("impl T2 for P { pub const i32 C = 1; }\nvoid fn main() { }", &["constants of a trait are public with the trait"]);
}

#[test]
fn wrong_declarations() {
    bad("impl P { const i32 B = 1; const i32 B = 2; }\nvoid fn main() { }", &["`B` is already declared here"]);
    bad("impl P { const i32 B = 1; }\nimpl P { const i32 B = 2; }\nvoid fn main() { }", &["`P` has two constants `B`"]);
    bad("impl P { const i32 K; }\nvoid fn main() { }", &["the constant `K` needs a value"]);
    bad("impl P { const i32 X = Self::Y; const i32 Y = Self::X; }\nvoid fn main() { }", &["the value of `P::X` depends on itself"]);
    bad("struct R<T> { T t; }\nimpl<T> R<T> { const usize X = Self::Y; const usize Y = Self::X; }\nvoid fn main() { x := R<i32>::X; }", &["depends on itself"]);
    bad("impl P { const u8 X = 300; }\nvoid fn main() { }", &["does not fit into `u8`"]);
    bad("impl P { const string X = 5; }\nvoid fn main() { }", &["expected `string`, found `i32`"]);
    bad("impl P { i32 fn f() { return 1; } const i32 X = P::f(); }\nvoid fn main() { }", &["`P::f` is not a `const fn`"]);
}

#[test]
fn wrong_uses() {
    bad("impl T1 for P { const i32 A = 1; const string B = \"x\"; }\nimpl T2 for P { }\nvoid fn main() { println(\"{0}\", P::C); }", &["`P` has the constant `C` from several traits: `T1`, `T2`"]);
    bad("void fn main() { println(\"{0}\", T1::C); }", &["`T1` is a trait"]);
    bad("void fn g<T>() { println(\"{0}\", T::A); }\nvoid fn main() { }", &["`T` has no constant `A`", "add `where T : T1`"]);
    bad("void fn g<T>() where T : T1 { println(\"{0}\", T::NO); }\nvoid fn main() { }", &["`T` has no constant `NO`"]);
    bad("impl P { const i32 X = 1; }\nvoid fn main() { println(\"{0}\", P::NO); }", &["`P` has no constant or function `NO`"]);
    bad("void fn g<T>() where T : T1 { i32[T::A] x = [0; 2]; }\nvoid fn main() { }", &["the length `T::A` depends on a type parameter"]);
}

/// Constants of `impl<T> Trait for T`, read on known types, in generic code and in
/// other constants, and constants of generic types as lengths.
#[test]
fn constants_given_to_every_type() {
    let out = run(r#"trait Shape { const u32 SIDES; }
struct Sq { i32 a; } struct Ci { i32 a; }
impl Shape for Sq { const u32 SIDES = 4; } impl Shape for Ci { const u32 SIDES = 0; } impl Shape for i32 { const u32 SIDES = 7; }
struct Buf<T, usize N> { T[N] a; }
impl<T, usize N> Shape for Buf<T, N> { const u32 SIDES = (u32)N; }
impl<T, usize N> Buf<T, N> { pub const usize SIZE = N * 2 + 1; }
trait Twice { const u32 TWICE; const usize LEN = (usize)Self::TWICE + 1; const string NAME = "n"; const (u32, u32) PAIR; }
impl<T> Twice for T where T : Shape { const u32 TWICE = T::SIDES * 2; const (u32, u32) PAIR = (T::SIDES, 360 / (T::SIDES + 1)); }
trait Def2 { const Self Z; } impl Def2 for i32 { const i32 Z = 3; } impl Def2 for Sq { const Sq Z = Sq { a = 5 }; }
trait Has<X> { const X[2] TWO; const usize K = 9; } impl<T> Has<T> for T where T : Def2 { const T[2] TWO = [T::Z, T::Z]; }
type S = Sq;
u32 fn g<T>() where T : Shape { return T::TWICE + Buf<T, 3>::TWICE; }
u32 fn h<T>() where T : Shape { return T::TWICE; }
const u32 G = Sq::TWICE + 1;
void fn main() {
    println("{0} {1} {2} {3}", Sq::TWICE, i32::TWICE, S::TWICE, Buf<u8, 5>::TWICE);
    println("{0} {1} {2}", Sq::LEN, Sq::NAME, Sq::PAIR);
    println("{0}", i32::PAIR.1);
    println("{0} {1}", g<Sq>(), h<Ci>());
    u8[Sq::LEN] a = [0; Sq::LEN]; u8[7] b = [1; Buf<i32, 3>::SIZE]; const usize M = Buf<u8, 4>::SIZE; u8[M] c = [2; M];
    println("{0} {1} {2} {3}", a.len, b.len, c.len, G);
    x := i32::TWO; println("{0} {1} {2}", x[1], i32::TWO[0], i32::K);
    y := Sq::TWO; println("{0}", y[0].a);
}
"#);
    assert_eq!(out, "8 14 8 10\n9 n (4, 72)\n45\n14 0\n9 7 9 9\n3 3 9\n5\n");
    fails("trait Tw { const u32 X; }\ntrait S { const u32 N; }\nimpl<T> Tw for T where T : S { const u32 X = T::N; }\nstruct Z { i32 a; }\nvoid fn main() { println(\"{0}\", Z::X); }\n", &["`Z` does not have the trait `Tw`"]);
}

/// `T::code()` where the trait has type arguments or is given to every type.
#[test]
fn functions_of_generic_and_blanket_traits() {
    let out = run(r#"struct Mine { i32 a; }
trait Convert<T> { i32 fn code(); }
impl Convert<f64> for Mine { i32 fn code() { return 64; } }
impl Convert<i32> for Mine { i32 fn code() { return 32; } }
i32 fn c<T>() where T : Convert<f64> { return T::code(); }
i32 fn d<T, X>() where T : Convert<X> { return T::code(); }
trait Every { i32 fn e(); i32 fn dd() { return 5; } } impl<T> Every for T { i32 fn e() { return 3; } }
i32 fn e<T>() where T : Every { return T::e(); }
i32 fn e2<T>() where T : Every { return T::dd(); }
void fn main() { println("{0} {1} {2} {3} {4}", c<Mine>(), d<Mine, i32>(), e<Mine>(), e<i32>(), e2<Mine>()); }
"#);
    assert_eq!(out, "64 32 3 3 5\n");
}

/// The value is computed when compiling, for the types the program uses.
#[test]
fn a_value_with_an_error_stops_the_compiler() {
    let with = |main: &str| {
        format!(
            "trait Shape {{ const u32 SIDES; const u32 ANGLE = 360 / Self::SIDES; }}\n\
             struct Sq {{ i32 a; }}\nstruct Ci {{ i32 a; }}\n\
             impl Shape for Sq {{ const u32 SIDES = 4; }}\nimpl Shape for Ci {{ const u32 SIDES = 0; }}\n\
             struct Info<T> {{ T t; }}\n\
             impl<T> Info<T> where T : Shape {{ const u32 A = 360 / T::SIDES; const u32 B = Self::A + 1; }}\n\
             u32 fn viaInfo<T>() where T : Shape {{ return Info<T>::B; }}\n\
             u32 fn viaT<T>() where T : Shape {{ return T::ANGLE; }}\n\
             void fn main() {{ println(\"{{0}} {{1}} {{2}}\", viaInfo<Sq>(), viaT<Sq>(), Sq::ANGLE); {main} }}\n"
        )
    };
    // `Ci::ANGLE` has no value, and nothing uses it.
    assert_eq!(run(&with("")), "91 90 90\n");
    let zero = "cannot be computed: division by zero";
    fails(&with("println(\"{0}\", Ci::ANGLE);"), &["the value of `Ci::ANGLE`", zero, "it is used here"]);
    fails(&with("println(\"{0}\", viaT<Ci>());"), &["the value of `Ci::ANGLE`", zero]);
    fails(&with("println(\"{0}\", Info<Ci>::A);"), &["the value of `Info<Ci>::A`", zero]);
    fails(&with("println(\"{0}\", viaInfo<Ci>());"), &["the value of `Info<Ci>::B`", zero]);
}

/// The same for every `const` and `static`.
#[test]
fn wrong_values_of_globals_and_local_constants() {
    let f = "const i32[3] T = [1, 2, 3];\nconst i32 fn at(usize i) { if (i == 2) { panic(\"no two\"); } return T[i]; }\n";
    fails(&format!("{f}const i32 A = 1 / 0;\nvoid fn main() {{ }}\n"), &["the value of `A` cannot be computed: division by zero"]);
    fails(&format!("{f}static i32 B = at(9);\nvoid fn main() {{ }}\n"), &["the value of `B` cannot be computed: index 9 is out of bounds", "in the value of this global"]);
    fails(&format!("{f}const i32 C = at(2);\nvoid fn main() {{ }}\n"), &["the value of `C` cannot be computed: no two"]);
    fails(&format!("{f}const u8 D = 255 + (u8)T[0];\nvoid fn main() {{ }}\n"), &["the value of `D` cannot be computed: integer overflow"]);
    fails(&format!("{f}void fn main() {{ const i32 Z = 0; const i32 E = 5 % Z; }}\n"), &["the value of `E` cannot be computed: division by zero"]);
}
