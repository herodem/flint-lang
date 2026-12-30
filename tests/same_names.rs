//! Methods of the same name from several traits, and `(h as Pilot).fly()`, `(Human as Pilot)::make()`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_same_names_test_{}_{n}", std::process::id()));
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

#[test]
fn methods_of_one_name() {
    let out = run(r#"use std::heap::{Box, List};
trait Pilot  { void fn fly(this); void fn up(mut this, i32 n); own Self fn make(); void fn twice(this) { this.fly(); this.fly(); } }
trait Wizard { void fn fly(this); own Self fn make(); void fn twice(this) { this.fly(); } i32 fn end(own this) { return 5; } }
struct Human { i32 h; }
impl Human { void fn fly(this) { println("mavam rukama"); } }
struct Bird { i32 h; }
enum Sky { Blue, Grey }
impl Pilot for Human { void fn fly(this) { println("letadlo"); } void fn up(mut this, i32 n) { this.h += n; } own Self fn make() { return Human { h = 1 }; } }
impl Wizard for Human { void fn fly(this) { println("koste"); } own Self fn make() { return Human { h = 100 }; } }
impl Pilot for Bird { void fn fly(this) { println("ptak"); } void fn up(mut this, i32 n) { } own Self fn make() { return Bird { h = 7 }; } }
impl Wizard for Sky { void fn fly(this) { println("obloha"); } Self fn make() { return Sky::Grey; } }
impl Pilot for i32 { void fn fly(this) { println("cislo {0}", this); } void fn up(mut this, i32 n) { } Self fn make() { return 7; } }
void fn pilot<T>(T t) where T : Pilot { t.fly(); t.twice(); }
void fn wizard<T>(T t) where T : Wizard { t.fly(); t.twice(); }
own T fn mk<T>() where T : Wizard { return T::make(); }
void fn both<T>(T t) where T : Wizard, Pilot { (t as Pilot).fly(); (t as Wizard).fly(); }
void fn main() {
    mut h := own Human { h = 1 };
    h.fly(); (h as Pilot).fly(); (h as Wizard).fly(); (h as Pilot).up(3); println("{0}", h.h);
    pilot(h); wizard(h); both(h);
    b := own Box<Bird>::new(own Bird { h = 1 });
    b.fly(); (b as Pilot).fly();
    Bird b2 = own Bird::make(); println("{0}", b2.h);
    s := Sky::make(); s.fly(); (s as Wizard).twice();
    Human m = own mk(); println("{0}", m.h);
    (5).fly(); println("{0}", i32::make());
    
    println("{0}", (m as Wizard).end());
}
"#);
    assert_eq!(out, r#"mavam rukama
letadlo
koste
4
letadlo
letadlo
letadlo
koste
koste
letadlo
koste
ptak
ptak
7
obloha
obloha
100
cislo 5
7
5
"#);
}

#[test]
fn tuples_and_generic_traits() {
    let out = run(r#"trait D { void fn d(this); } trait E { void fn d(this); }
impl<A, B> D for (A, B) { void fn d(this) { println("D"); } } impl E for (i32, i32) { void fn d(this) { println("E"); } }
void fn main() { (1, "a").d(); ((1, 2) as D).d(); ((1, 2) as E).d(); }
"#);
    assert_eq!(out, r#"D
D
E
"#);
}

#[test]
fn one_trait_with_several_arguments() {
    let out = run(r#"trait Conv<T> { T fn conv(this, T add); }
trait Other { void fn conv(this); }
struct A { i32 x; }
impl Conv<i32> for A { i32 fn conv(this, i32 add) { return this.x + add; } }
impl Conv<f64> for A { f64 fn conv(this, f64 add) { return 0.5 + add; } }
impl Other for A { void fn conv(this) { println("other"); } }
void fn main() { a := own A { x = 1 }; println("{0} {1}", (a as Conv).conv(2), (a as Conv).conv(1.5)); (a as Other).conv(); }
"#);
    assert_eq!(out, r#"3 2
other
"#);
}

#[test]
fn unclear_and_wrong_calls() {
    fails(r#"trait Pilot  { void fn fly(this); void fn up(mut this); own Self fn make(); }
trait Wizard { void fn fly(this); own Self fn make(); }
struct Human { i32 h; }
struct Fish { i32 h; }
impl Pilot for Human { void fn fly(this) { } void fn up(mut this) { } own Self fn make() { return Human { h = 1 }; } }
impl Wizard for Human { void fn fly(this) { } own Self fn make() { return Human { h = 100 }; } }
void fn both<T>(T t) where T : Wizard, Pilot { t.fly(); }
void fn main() {
    mut h := own Human::make();
h.fly(); Pilot::fly(h); Pilot::up(mut h, 3); Pilot::make(); (own Fish { h = 1 } as Pilot).fly(); (h as Pilot).walk(); (h as Pilot).make();
    h.fly;
}
"#, &[r#"`T` has a method `fly` from several traits: `Pilot`, `Wizard`"#, "`(value as Pilot).fly(...)`", r#"`Human` has a method `make` from several traits"#, "`(Human as Pilot)::make(...)`", r#"`Human` has a method `fly` from several traits"#, "a trait is chosen with `as`, not with `Pilot::`", "write `(h as Pilot).fly()`", "write `(h as Pilot).up(...)`", "`(MyType as Pilot)::make(...)`", r#"`Fish` does not have the trait `Pilot`"#, r#"trait `Pilot` has no method `walk`"#, "`make` of the trait `Pilot` does not take `this`"]);
}

#[test]
fn chosen_with_as() {
    let out = run(r##"use std::heap::{Box, String};
trait Pilot { const i32 SALARY; void fn fly(this); void fn up(mut this, i32 n); own Self fn make(); void fn twice(this) { (this as Pilot).fly(); this.fly(); } i32 fn end(own this) { return 5; } own Self fn of<T>(T x, own String s) where T : Printable; i32 fn code(i32 a, i32 b) { return a - b; } }
trait Wizard { const i32 SALARY = 7; void fn fly(this); own Self fn make(); void fn twice(this) { this.fly(); } i32 fn end(own this) { return 6; } }
struct Human { i32 h; }
impl Human { void fn fly(this) { println("rukama"); } }
struct Bird { i32 h; }
enum Sky { Blue, Grey }
impl Pilot for Human { const i32 SALARY = 100; void fn fly(this) { println("letadlo"); } void fn up(mut this, i32 n) { this.h += n; } own Self fn make() { return Human { h = 1 }; } own Self fn of<T>(T x, own String s) where T : Printable { println("{0} {1}", x, s); return Human { h = (i32)s.len() }; } }
impl Wizard for Human { void fn fly(this) { println("koste"); } own Self fn make() { return Human { h = 100 }; } }
impl Pilot for Bird { const i32 SALARY = 3; void fn fly(this) { println("ptak"); } void fn up(mut this, i32 n) { } own Self fn make() { return Bird { h = 7 }; } own Self fn of<T>(T x, own String s) where T : Printable { return Bird { h = 0 }; } }
impl Wizard for Sky { void fn fly(this) { println("obloha"); } Self fn make() { return Sky::Grey; } }
impl Wizard for (i32, i32) { void fn fly(this) { println("dvojice"); } Self fn make() { return (1, 2); } }
trait Z { const i32 SALARY; }
impl<T> Z for T[] { const i32 SALARY = 77; }
impl Wizard for i32 { void fn fly(this) { println("cislo {0}", this); } Self fn make() { return 7; } }
trait Conv<T> { const i32 N; T fn conv(this, T add); i32 fn size(T x); }
struct A { i32 x; }
impl Conv<i32> for A { const i32 N = 1; i32 fn conv(this, i32 add) { return this.x + add; } i32 fn size(i32 x) { return 4; } }
impl Conv<f64> for A { const i32 N = 2; f64 fn conv(this, f64 add) { return 0.5 + add; } i32 fn size(f64 x) { return 8; } }
void fn both<T>(T t) where T : Wizard, Pilot { (t as Pilot).fly(); (t as Wizard).fly(); println("{0} {1}", (T as Pilot)::SALARY, (T as Wizard)::SALARY); }
const i32 SUM = (Human as Pilot)::SALARY + (Human as Wizard)::SALARY;
void fn main() {
    mut h := own Human { h = 1 };
    h.fly(); (h as Pilot).fly(); (h as Wizard).fly(); (h as Pilot).up(3); println("{0}", h.h);
    both(h);
    b := own Box<Human>::new(own Human { h = 1 });
    b.fly(); (b as Wizard).fly();
    m := own (Human as Wizard)::make(); println("{0}", m.h);
    Human m2 = own (Human as Pilot)::make(); println("{0}", m2.h);
    m3 := own (Human as Pilot)::of(3.5, own String::from("abc")); println("{0}", m3.h);
    m4 := own (Human as Pilot)::of<string>("q", own String::from("abcd")); println("{0}", m4.h);
    println("{0} {1} {2}", SUM, (Human as Pilot)::code(9, 4), (Sky as Wizard)::make());
    println("{0} {1}", ((i32, i32) as Wizard)::make().1, (i32 as Wizard)::make());
    println("{0} {1}", (u8[] as Z)::SALARY, ((i32, i32) as Wizard)::SALARY);
    a := own A { x = 1 };
    println("{0} {1} {2}", (a as Conv).conv(2), (a as Conv<f64>).conv(2.0), (a as Conv<i32>).conv(1));
    println("{0} {1} {2} {3}", (A as Conv<i32>)::N, (A as Conv<f64>)::N, (A as Conv<f64>)::size(1.0), (A as Conv<i32>)::size(1));
    i32[] arr = [0; (Human as Wizard)::SALARY];
    println("{0}", arr.len);
    println("{0}", (h as Wizard).end());
    f := void fn() => { (m as Pilot).fly(); }; f();
    mut m5 := own (Human as Pilot)::make();
    mut g := void fn() => { (m5 as Pilot).up(5); }; g(); println("{0}", m5.h);
    println("{0}", (3 as Comparable).compare(4));
    (5 as Wizard).twice();
    println("{0}", (-5 as Equatable).equals(-5));
}
"##);
    assert_eq!(out, r##"rukama
letadlo
koste
4
letadlo
koste
100 7
rukama
koste
100
1
3.5 abc
3
q abcd
4
107 5 Grey
2 7
77 7
3 2.5 2
1 2 8 4
7
6
letadlo
6
-1
cislo 5
true
"##);
}

#[test]
fn chosen_functions_of_all_kinds() {
    let out = run_files(&[("main.fl", r##"use std::heap::{String, List};
use std::json;
use std::serde::Deserialize;
use shapes::{Named, Look};
use shapes;
#[derive(Deserialize)]
struct P { i32 a; }
trait Mk<'a> { own Self fn make(string<'a> s); string<'a> fn first(&this); }
struct Tok<'a> { string<'a> s; }
impl Mk<'a> for Tok<'a> { own Self fn make(string<'a> s) { return Tok { s = s }; } string<'a> fn first(&this) { return this.s; } }
trait Log { void fn all<Args...>(string head, Args... args) where Args : Printable; unsafe i32 fn raw(*const i32 p); void fn bump(mut i32 x, own String s); i32 fn twice(i32 x); string fn pick(string a); }
trait Other { void fn equals(this, i32 x); void fn clone(this); void fn bump(mut i32 x, own String s); }
struct H { i32 v; }
impl H { void fn t(this) { (this as Other).clone(); } void fn u(&this) { (this as Other).clone(); (*this as Other).clone(); } void fn w(&mut this) { (this as Other).equals(4); } }
impl Log for H { void fn all<Args...>(string head, Args... args) where Args : Printable { string::format("{0}", head); println("{0}", args...); } unsafe i32 fn raw(*const i32 p) { unsafe { return *p; } } void fn bump(mut i32 x, own String s) { x += 1; println("{0}", s); } i32 fn twice(i32 x) { return 2 * x; } string fn pick(string a) { return a; } }
impl Other for H { void fn equals(this, i32 x) { println("other {0}", x); } void fn clone(this) { println("other clone"); } void fn bump(mut i32 x, own String s) { x += 100; } }
impl Equatable for H { bool fn equals(this, H o) { return this.v == o.v; } }
impl Clone for H { own H fn copy(this) { return H { v = this.v }; } }
trait HasId { type Id; const u32 ID; Self::Id fn id(this); own Self::Id fn zero(); }
impl HasId for H { type Id = u64; const u32 ID = 9; u64 fn id(this) { return 5; } u64 fn zero() { return 11; } }
own T::Id fn getz<T>() where T : HasId { return (T as HasId)::zero(); }
struct Buf<T, usize N> { T[N] d; }
impl<T, usize N> HasId for Buf<T, N> { type Id = usize; const u32 ID = (u32)N * 2; usize fn id(this) { return N; } usize fn zero() { return N + 1; } }
impl Default for H { own Self fn default() { return H { v = 42 }; } }
impl Mk2 for H { own H fn mk(i32 a) { return H { v = a }; } }
impl Mk3 for H { own H fn mk(i32 a) { return H { v = 2 * a }; } }
trait Mk2 { own Self fn mk(i32 a); }
trait Mk3 { own Self fn mk(i32 a); }
void fn main() {
 
    t := own (Tok as Mk)::make("abc"); println("{0}", (t as Mk).first());
    h := own H { v = 3 };
    (H as Log)::all("q", 1);
    i32 z = 8; unsafe { println("{0}", (H as Log)::raw(&z)); }
    mut n := 1; (H as Log)::bump(mut n, own String::from("s")); (H as Other)::bump(mut n, own String::from("s")); println("{0}", n);
    println("{0} {1}", (H as Log)::twice(4), (H as Log)::pick("pp"));
    (h as Other).equals(3); println("{0}", (h as Equatable).equals(H { v = 3 }));
    c := own (h as Clone).copy(); (c as Other).clone(); h.t(); h.u(); mut hh := own H { v = 1 }; hh.w();
    println("{0} {1} {2}", (h as HasId).id(), (H as HasId)::zero(), getz<H>());
    println("{0} {1} {2}", (Buf<u8, 4> as HasId)::ID, (Buf<u8, 4> as HasId)::zero(), (H as HasId)::ID);
    println("{0} {1}", ((H as Default)::default()).v, (i32 as Default)::default());
    (h as shapes::Look).look(); println("{0} {1}", (shapes::Box2 as Named)::NAME, (shapes::Box2 as shapes::Named)::make().w);

}
"##), ("shapes.fl", r##"pub trait Named { const string NAME; own Self fn make(); }
pub trait Look { void fn look(this); }
pub struct Box2 { pub i32 w; }
impl Named for Box2 { const string NAME = "box"; own Self fn make() { return Box2 { w = 6 }; } }
impl<T> Look for T { void fn look(this) { println("look"); } }
"##)]);
    assert_eq!(out, r##"abc
1
8
s
102
8 pp
other 3
true
other clone
other clone
other clone
other clone
other 4
5 11 11
8 5 9
42 0
look
box 6
"##);
}

#[test]
fn chosen_constant_as_a_length() {
    let out = run(r##"trait D { const usize SLOTS; } trait E { const usize SLOTS; }
struct Jan { i32 v; }
impl D for Jan { const usize SLOTS = 3; } impl E for Jan { const usize SLOTS = 4; }
struct R { i32[(Jan as E)::SLOTS] a; }
void fn main() { u8[(Jan as D)::SLOTS] a = [0; (Jan as D)::SLOTS]; r := own R { a = [1; (Jan as E)::SLOTS] }; println("{0} {1}", a.len, r.a.len); }
"##);
    assert_eq!(out, "3 4\n");
}

#[test]
fn a_function_of_a_trait_as_a_value() {
    let dir = project(&[("main.fl", r##"trait M { i32 fn f(i32 a); } trait N { i32 fn f(i32 a); }
struct H { i32 v; }
impl M for H { i32 fn f(i32 a) { return a; } } impl N for H { i32 fn f(i32 a) { return 2 * a; } }
void fn main() { g := (H as N)::f; h := (H as M)::f; println("{0} {1}", g(3), h(3)); }"##)]);
    let (ok, out, err) = flint(&dir, "run --interp");
    assert!(ok, "{err}");
    assert_eq!(out, "6 3\n");
}

#[test]
fn wrong_uses_of_as() {
    let bad = |lines: &str, expected: &[&str]| {
        let src = r##"trait Pilot { const i32 SALARY; void fn fly(this); void fn up(mut this, i32 n); own Self fn make(); }
trait Conv<T> { const i32 N; T fn conv(this, T add); }
enum Color { Red, Blue }
struct Human { i32 h; }
struct Fish { i32 h; }
impl Pilot for Human { const i32 SALARY = 100; void fn fly(this) { } void fn up(mut this, i32 n) { this.h += n; } own Self fn make() { return Human { h = 1 }; } }
impl Conv<i32> for Fish { const i32 N = 1; i32 fn conv(this, i32 add) { return add; } }
impl Conv<f64> for Fish { const i32 N = 2; f64 fn conv(this, f64 add) { return add; } }
void fn main() { h := own Human { h = 1 }; f := own Fish { h = 1 }; x := 3; LINE }"##;
        fails(&src.replace("LINE", lines), expected);
    };
    // Found before the types are checked.
    bad("(Human as Pilot)::fly();\nprintln(\"{0}\", (Human as Pilot)::NOPE);\nprintln(\"{0}\", (Human as Fish)::NOPE);\nprintln(\"{0}\", (Fish as Conv)::N);\nprintln(\"{0}\", (Human as Pilot<i32>)::SALARY);", &[
        "`fly` of the trait `Pilot` takes `this`, so it is called on a value",
        "trait `Pilot` has no constant or function `NOPE`",
        "`Fish` is not a trait",
        "say which one is meant: `(Fish as Conv<T>)::N`",
        "write `(Human as Pilot)::SALARY`",
    ]);
    // `as` converts nothing and gives nothing that could be kept; the value has the trait.
    bad("v0 := x as f64;\nv1 := (x + 1) as u8;\nv2 := 1 as Color;\nv3 := h as Pilot;\nv4 := (h as Pilot);\n(h as Pilot).h;\n(h as Pilot).up(1);\n(f as Pilot).fly();\n(h as Human).fly();\n(Human as Pilot).fly();\n(f as Conv<u8>).conv(1);\n(f as Conv<u8, u8>).conv(1);\nv12 := Pilot::fly;\nv13 := own (Fish as Pilot)::make();\nprintln(\"{0}\", (Fish as Pilot)::SALARY);", &[
        "`as` does not convert values", "`(f64)x`",
        "`as` does not convert values", "`(u8)(...)`",
        "`as` does not convert values", "`(Color)1`",
        "`as` only chooses a trait, directly before `.` or `::`", "`(h as Pilot).method(...)`",
        "`as` only chooses a trait",
        "only a method can be chosen with `as`",
        "because `h` is not `mut`",
        "`Fish` does not have the trait `Pilot`", "add `impl Pilot for Fish { ... }`",
        "`Human` is not a trait",
        "`Human` is a type, but `.` needs a value",
        "`Fish` does not have the trait `Conv<u8>`",
        "trait `Conv` has 1 type argument(s), but 2 were given",
        "`Pilot` is a trait", "`(value as Pilot).fly(...)`",
        "`Fish` does not have the trait `Pilot`",
        "`Fish` does not have the trait `Pilot`",
    ]);
}
