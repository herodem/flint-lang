//! Traits for tuples: `impl MyTrait for (string, u16)`, `impl<A, B> MyTrait for (A, B)`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_tuple_test_{}_{n}.fl", std::process::id()));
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

/// Every kind of target, called directly, from generic code, from a default method and through a generic struct.
#[test]
fn concrete_partial_and_generic_tuples() {
    let src = r#"
use std::heap::List;
use std::heap::String;

struct Point { i32 x; i32 y; }
enum Color { Red, Green }

trait Describe { void fn describe(this); void fn twice(this) { this.describe(); this.describe(); } }
impl Describe for i32 { void fn describe(this) { println("i32 {0}", this); } }
impl Describe for string { void fn describe(this) { println("string {0}", this); } }
impl Describe for (string, u16) { void fn describe(this) { println("host {0} port {1}", this.0, this.1); } }
impl<A> Describe for (A, Point) where A : Describe { void fn describe(this) { this.0.describe(); println("point {0} {1}", this.1.x, this.1.y); } }
impl<A, B> Describe for (A, B, bool) where A : Describe where B : Describe { void fn describe(this) { this.0.describe(); this.1.describe(); println("{0}", this.2); } }
impl Describe for (Color, i32) { void fn describe(this) { println("color {0} {1}", this.0, this.1); } }
impl Describe for (List<i32>, i32) { void fn describe(this) { println("ints {0}", this.0.len()); } }
impl Describe for (List<string>, i32) { void fn describe(this) { println("texts {0}", this.0.len()); } }
impl<T, usize N> Describe for (T[N], u8) where T : Describe { void fn describe(this) { println("array of {0}", N); this.0[0].describe(); } }
impl Describe for ((i32, i32), i32) { void fn describe(this) { println("nested {0}", this.0.1); } }
impl<T> Describe for (T, T, T, T) where T : Describe { void fn describe(this) { println("pair"); this.0.describe(); this.1.describe(); } }

trait Shift { void fn shift(mut this, i32 by); Self fn swapped(own this); }
impl Shift for (i32, i32) {
    void fn shift(mut this, i32 by) { this.0 += by; this.1 -= by; }
    Self fn swapped(own this) { return (this.1, this.0); }
}
void fn show<T>(T x) where T : Describe { x.describe(); }
void fn show2<T>(T x) where T : Describe { show(x); x.twice(); }
struct Holder<T> { T v; }
impl<T> Holder<T> where T : Describe { void fn go(this) { this.v.describe(); } }

void fn main() {
    t := ("localhost", (u16)80);
    t.describe();
    show(t);
    ("x", (u16)1).describe();
    p := own (5, Point { x = 1, y = 2 });
    p.describe(); show2(p);
    show((1, "a", true));
    show((Color::Red, 3));
    mut l := own List<i32>::new(); l.push(4);
    a := own (own l, 1);
    a.describe(); show2(a);
    b := own (own List<string>::new(), 1);
    b.describe(); show2(b);
    h := own Holder { v = own b };
    h.go();
    i32[3] ar = [7, 8, 9];
    show((ar, (u8)1));
    show(((1, 2), 3));
    show(("a", "b", "c", "d"));
    mut m := (10, 20);
    m.shift(3);
    println("{0}", m);
    println("{0}", m.swapped());
}
"#;
    let want = "\
host localhost port 80
host localhost port 80
host x port 1
i32 5
point 1 2
i32 5
point 1 2
i32 5
point 1 2
i32 5
point 1 2
i32 1
string a
true
color Red 3
ints 1
ints 1
ints 1
ints 1
texts 0
texts 0
texts 0
texts 0
texts 0
array of 3
i32 7
nested 2
pair
string a
string b
(13, 17)
(17, 13)
";
    assert_eq!(run_both(src), want);
}

/// Functions without `this`, associated types, generic traits, operators, blanket impls.
#[test]
fn functions_associated_types_and_operators() {
    let src = r#"
use std::heap::List;
use std::heap::String;
trait Make { own Self fn make(); }
impl Make for i32 { i32 fn make() { return 7; } }
impl Make for f64 { f64 fn make() { return 1.5; } }
impl Make for String { own String fn make() { return String::from("made"); } }
impl<A, B> Make for (A, B) where A : Make where B : Make { own Self fn make() { return (own A::make(), own B::make()); } }
own T fn build<T>() where T : Make { return T::make(); }

trait Tell { void fn tell(this); }
impl<B, A> Tell for (A, B) where A : Make, Printable where B : Make, Printable { void fn tell(this) { a := own A::make(); b := own B::make(); println("{0} {1} | {2} {3}", this.0, this.1, a, b); } }
void fn tellIt<T>(T x) where T : Tell { x.tell(); }

trait First { type Item; Self::Item fn head(this); }
impl<A> First for (A, bool) where A : Copy { type Item = A; A fn head(this) { return this.0; } }
impl First for (i32, i32, i32) { type Item = i64; i64 fn head(this) { return (i64)this.0 * 100; } }
T::Item fn headOf<T>(T x) where T : First where T::Item : Copy { return x.head(); }

trait Into2<T> { T fn into2(this); }
impl Into2<i32> for (i32, i32) { i32 fn into2(this) { return this.0 + this.1; } }
impl Into2<f64> for (i32, i32) { f64 fn into2(this) { return (f64)this.0 / 2.0; } }
impl<A> Into2<A> for (A, char) where A : Copy { A fn into2(this) { return this.0; } }
T fn conv<S, T>(S s, T like) where S : Into2<T> where T : Copy { return s.into2(); }

trait Eat { i32 fn eat(own this); }
impl Eat for (String, List<i32>) { i32 fn eat(own this) { return (i32)(this.0.len() + this.1.len()); } }
i32 fn feed<T>(own T x) where T : Eat { return x.eat(); }

struct Row { i32 r; }
impl Index<Row> for (i32, i32) { type Output = i32; i32 fn index(this, Row k) { return k.r == 0 ? this.0 : this.1; } }
impl Add<Row> for (i32, i32) { type Output = (i32, i32); (i32, i32) fn add(this, Row o) { return (this.0 + o.r, this.1 + o.r); } }

trait Any2 { void fn any2(this); }
impl<T> Any2 for T { void fn any2(this) { println("any"); } }
void fn anyIt<T>(T x) where T : Any2 { x.any2(); }

void fn main() {
    a := build<(i32, f64)>();
    println("{0}", a);
    b := own build<((i32, String), f64)>();
    println("{0}", b);
    (1, 2.5).tell(); tellIt((1, 2.5)); tellIt((2.5, 1));
    s := own (own String::from("s"), 3);
    s.tell(); tellIt(s);
    println("{0} {1}", (5, true).head(), (5, 6, 7).head());
    println("{0} {1}", headOf((2.5, true)), headOf((5, 6, 7)));
    println("{0} {1} {2}", conv((3, 4), 0), conv((3, 4), 0.0), conv((2.5, 'c'), 0.0));
    mut l := own List<i32>::new(); l.push(1);
    e := own (own String::from("abc"), own l);
    println("{0}", feed(own e));
    p := (10, 20);
    println("{0} {1}", p[Row { r = 1 }], p + Row { r = 5 });
    p.any2(); anyIt(p);
}
"#;
    let want = "\
(7, 1.5)
((7, made), 1.5)
1 2.5 | 7 1.5
1 2.5 | 7 1.5
2.5 1 | 1.5 7
s 3 | made 7
s 3 | made 7
5 500
2.5 500
7 1.5 2.5
4
20 (15, 25)
any
any
";
    assert_eq!(run_both(src), want);
}

/// Move types in tuples: methods with `mut this` and `own this`, cleaning up, types made of type parameters.
#[test]
fn tuples_that_own_their_parts() {
    let src = r#"
use std::heap::String;
use std::heap::List;
struct Point { i32 x; i32 y; }
trait Area { i32 fn area(this); own Self fn same(this); }
impl Area for (Point, Point) {
    i32 fn area(this) { return (this.1.x - this.0.x) * (this.1.y - this.0.y); }
    own Self fn same(this) { return this.copy(); }
}
impl<T> Area for (T, Point, i32) where T : Area, Clone { i32 fn area(this) { return this.0.area() * this.2; } own Self fn same(this) { return this.copy(); } }
trait Make { own Self fn make(); }
impl Make for i32 { i32 fn make() { return 7; } }
impl Make for f64 { f64 fn make() { return 1.5; } }
impl<A, B> Make for (A, B) where A : Make where B : Make { own Self fn make() { return (own A::make(), own B::make()); } }
own T fn build<T>() where T : Make { return T::make(); }
own (T, i32) fn wrap<T>() where T : Make { return build<(T, i32)>(); }
struct Loud { string n; }
impl Drop for Loud { void fn drop(mut this) { println("drop {0}", this.n); } }
trait Take { void fn take(own this); void fn poke(mut this); }
impl<A> Take for (A, Loud) { void fn take(own this) { println("took {0}", this.1.n); } void fn poke(mut this) { this.1.n = "poked"; } }
void fn go<T>(mut T t) where T : Take { t.poke(); }
own List<T> fn lists<T>() where T : Make { return build<List<T>>(); }
impl<T> Make for List<T> where T : Make { own Self fn make() { mut l := own List<T>::new(); l.push(own T::make()); return l; } }
void fn main() {
    println("{0} {1}", lists<f64>()[0], build<(List<(f64, i32)>, i32)>().0[0]);
    r := own (Point { x = 1, y = 1 }, Point { x = 4, y = 3 });
    println("{0}", r.area());
    b := own r.same();
    println("{0}", (b, Point { x = 0, y = 0 }, 5).area());
    println("{0}", wrap<f64>());
    mut t := own (own String::from("a"), Loud { n = "one" });
    go(mut t); println("{0}", t.1.n);
    t.take();
    println("end");
}
"#;
    let want = "\
1.5 (1.5, 7)
6
30
(1.5, 7)
poked
took poked
drop poked
end
";
    assert_eq!(run_both(src), want);
}

/// `T::make()` inside methods of blanket and slice impls gets the type of the value.
#[test]
fn type_parameter_functions_in_methods() {
    let src = r#"
trait Make { own Self fn make(); }
impl Make for i32 { i32 fn make() { return 7; } }
impl Make for f64 { f64 fn make() { return 1.5; } }
trait Show { void fn sh(this); }
trait Show2 { void fn sh2(this); }
impl<T> Show for T[] where T : Make, Printable { void fn sh(this) { println("{0}", T::make()); } }
impl<T> Show2 for T where T : Make, Printable { void fn sh2(this) { println("blanket {0}", T::make()); } }
impl Show2 for bool { void fn sh2(this) { println("bool"); } }
struct P { i32 a; }
impl Show2 for P { void fn sh2(this) { println("P"); } }
void fn main() {
    i32[2] a = [1,2]; f64[1] b = [1.0];
    a.sh();    b.sh();
    (1.0).sh2(); x := 5; x.sh2(); true.sh2();
}
"#;
    let want = "\
7
1.5
blanket 1.5
blanket 7
bool
";
    assert_eq!(run_both(src), want);
}

#[test]
fn errors_in_headers() {
    let cases = [
        (r#"impl (i32, i32) { void fn d(this) { } }"#, "a tuple cannot get methods of its own"),
        (r#"trait D { void fn d(this); } impl D for (i32, i32) { void fn d(this) { } } impl<A> D for (A, i32) { void fn d(this) { } }"#, "fit the same tuple"),
        (r#"trait D { void fn d(this); } impl<A> D for (A, i32) { void fn d(this) { } } impl<B> D for (string, B) { void fn d(this) { } }"#, "fit the same tuple"),
        (r#"trait D { void fn d(this); } impl D for (i32, i32) { void fn d(this) { } } impl D for (i32, i32) { void fn d(this) { } }"#, "`(i32, i32)` already has `impl D`"),
        (r#"trait D { void fn d(this); } trait E { void fn d(this); } impl<A, B> D for (A, B) { void fn d(this) { } } impl E for (i32, i32) { void fn d(this) { } } void fn f() { (1, 2).d(); }"#, "`(i32, i32)` has a method `d` from several traits: `D`, `E`"),
        (r#"struct P { i32 x; } impl Printable for (P, i32) { void fn write(this, mut Writer out) { } }"#, "only the standard library may write this impl"),
        (r#"trait D { void fn d(this); } impl<A, B> D for (A, i32) { void fn d(this) { } }"#, "`B` is not used by the type `(A, i32)`"),
        (r#"trait D { void fn d(this); } impl D for (i32, i32) { }"#, "is missing the method `d`"),
        (r#"trait D { void fn d(this); } impl D for (i32, i32)[] { void fn d(this) { } }"#, "an `impl` cannot be written for"),
    ];
    for (src, want) in cases {
        let err = error(&format!("{src}\nvoid fn main() {{ }}\n"));
        assert!(err.contains(want), "expected `{want}` in:\n{err}");
    }
}

#[test]
fn errors_at_calls() {
    let err = error("trait D { void fn d(this); }\nimpl D for (i32, i32) { void fn d(this) { } }\nvoid fn main() { (1, \"a\").d(); }\n");
    assert!(err.contains("`(i32, string)` has no method `d`"), "{err}");
    let err = error("trait D { void fn d(this); }\nimpl<A> D for (A, i32) where A : D { void fn d(this) { } }\nvoid fn main() { (\"a\", 1).d(); }\n");
    assert!(err.contains("`string` does not have the trait `D`"), "{err}");
}

/// Impls that never fit the same tuple stand side by side: `(T, T)` and `(i32, string)`.
#[test]
fn impls_side_by_side() {
    let src = r#"
trait D { void fn d(this); }
impl<T> D for (T, T) { void fn d(this) { println("same"); } }
impl D for (i32, string) { void fn d(this) { println("number and text"); } }
impl D for (u8, i32) { void fn d(this) { println("byte {0}", this.0); } }
impl<A, B> D for (A, B, i32) { void fn d(this) { println("three"); } }
void fn show<T>(T x) where T : D { x.d(); }
void fn main() {
    (1, 2).d(); (1, "a").d(); (1, 2, 3).d();
    show(("x", "y")); show((1, "a")); show(((u8)4, 5)); show(("a", 2.5, 3));
}
"#;
    assert_eq!(run_both(src), "same\nnumber and text\nthree\nsame\nnumber and text\nbyte 4\nthree\n");
}

/// Number literals in a tuple take the types of the only impl that fits (like Rust).
#[test]
fn literals_take_the_types_of_the_impl() {
    let src = r#"
trait D { void fn d(this); }
impl D for (string, u16) { void fn d(this) { println("{0} {1}", this.0, this.1.toString()); } }
impl D for ((u8, f64), bool) { void fn d(this) { u8 b = this.0.0; println("{0} {1}", b, this.0.1); } }
void fn show<T>(T x) where T : D { x.d(); }
void fn main() {
    show(("a", 80));
    port := 443;
    show(("b", port));
    show(((7, 2.0), true));
}
"#;
    assert_eq!(run_both(src), "a 80\nb 443\n7 2\n");
    let err = error("trait D { void fn d(this); }\nimpl D for (string, u16) { void fn d(this) { } }\nvoid fn show<T>(T x) where T : D { x.d(); }\nvoid fn main() { show((\"a\", 70000)); }\n");
    assert!(err.contains("70000"), "{err}");
}

/// `Result<T, E>` gets traits like a tuple, and `void` like the other built-in types.
#[test]
fn traits_for_result_and_void() {
    let src = r#"
trait Say { void fn say(this); i32 fn eat(own this); void fn twice(this) { this.say(); this.say(); } }
impl Say for void { void fn say(this) { println("nothing"); } i32 fn eat(own this) { return 2; } }
impl Say for i32 { void fn say(this) { println("i32 {0}", this); } i32 fn eat(own this) { return this; } }
impl<T, E> Say for Result<T, E> where T : Say {
    void fn say(this) { println("ok {0}", this.isOk()); }
    i32 fn eat(own this) { match (own this) { Ok(v) => { v.say(); return v.eat(); } Err(e) => { return 9; } } }
}
trait Kind { i32 fn kind(this); own String fn name(); }
impl Kind for Result<i32, string> { i32 fn kind(this) { return 1; } own String fn name() { return String::from("number"); } }
impl<E> Kind for Result<void, E> { i32 fn kind(this) { return 2; } own String fn name() { return String::from("void"); } }

void fn both<T>(T x) where T : Say { x.say(); }
i32 fn eat<T>(own T x) where T : Say { return x.eat(); }
own String fn name<T>() where T : Kind { return T::name(); }

void fn main() {
    Result<void, i32> r = Ok();
    r.twice();
    both(r);
    println("{0} {1}", eat(r), r.eat());
    Result<i32, string> n = Ok(5);
    println("{0} {1}", eat(n), n.unwrap());
    Result<i32, string> bad = Err("x");
    println("{0}", bad.eat());
    println("{0} {1}", n.kind(), r.kind());
    println("{0} {1}", own name<Result<i32, string>>(), own name<Result<void, bool>>());
}
"#;
    assert_eq!(run_both(src), "ok true\nok true\nok true\nnothing\nnothing\n2 2\ni32 5\n5 5\n9\n1 2\nnumber void\n");
}

#[test]
fn errors_of_impls_for_result() {
    let e = error("trait A { i32 fn a(this); } impl A for Result<i32, string> { i32 fn a(this) { return 1; } } impl<E> A for Result<i32, E> { i32 fn a(this) { return 2; } } void fn main() { }");
    assert!(e.contains("fit the same type"), "{e}");
    let e = error("impl Result<i32, i32> { void fn x(this) { } } void fn main() { }");
    assert!(e.contains("`Result` cannot get methods of its own"), "{e}");
}
