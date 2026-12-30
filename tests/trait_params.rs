//! Tests of the traits that std needs in general: `Iterator<Item = T>` in bounds, default types of trait parameters (`Equatable<T = Self>`), and `==` on slices and lists.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint run` on the program (`--interp`: in the interpreter) with the arguments after `--`.
/// Returns (success, stdout, stderr), without colors.
fn flint(src: &str, interp: bool, args: &[&str]) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_traits2_test_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint"));
    c.arg("run").args(interp.then_some("--interp")).arg(&path).current_dir(&dir);
    if !args.is_empty() {
        c.arg("--").args(args);
    }
    let out = c.env("FLINT_TEST_SET", "from outside").env_remove("FLINT_TEST_UNSET").output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = s.split('\u{1b}');
        let mut out = parts.next().unwrap_or("").to_string();
        parts.for_each(|p| out.push_str(p.split_once('m').map_or("", |x| x.1)));
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and as a native program; both must print `expected`.
fn both(src: &str, expected: &str) {
    for interp in [true, false] {
        let (ok, out, err) = flint(src, interp, &[]);
        assert!(ok, "program failed (interpreter: {interp}):\n{err}");
        assert_eq!(out, expected, "interpreter: {interp}\n{err}");
        assert!(interp || !err.contains("runs in the interpreter") || err.contains("clang was not found"), "not native:\n{err}");
    }
}

#[test]
fn associated_types_in_bounds() {
    both(
        r##"
trait Into { type Item; type Iter : Iterator<Item = Item>; own Iter fn into(own this); }
impl<I> Into for I where I : Iterator { type Item = I::Item; type Iter = I; own I fn into(own this) { return this; } }
struct C { i32 n; }
impl Iterator for C { type Item = i32; Option<i32> fn next(mut this) { if (this.n == 0) { return None; } this.n -= 1; return Some(this.n); } }
struct W { i32 k; }
impl Into for W { type Item = i32; type Iter = C; own C fn into(own this) { return C { n = this.k }; } }
trait Ext<T> { void fn ext<I>(mut this, own I items) where I : Into<Item = T>; }
struct Sum<T> { List<T> l; }
use std::heap::List;
impl<T> Ext<T> for Sum<T> { void fn ext<I>(mut this, own I items) where I : Into<Item = T> { foreach (x in own items.into()) { this.l.push(own x); } } }
void fn fill<E>(mut E e) where E : Ext<i32> { e.ext(own W { k = 2 }); }
own List<T> fn collect<I, T>(own I it) where I : Iterator<Item = T> { mut l := own List<T>::new(); foreach (x in own it) { l.push(own x); } return l; }
own Option<I::Item> fn first<I>(mut I it) where I : Iterator { foreach (x in mut it) { return Some(own x); } return None; }
void fn main() {
    c := own C { n = 3 };
    mut s := own Sum<i32> { l = own List::new() };
    s.ext(own c); s.ext(own W { k = 2 }); fill(mut s);
    println("{0}", s.l);
    println("{0}", collect(own C { n = 4 }));
    mut d := own C { n = 9 }; println("{0} {1}", first(mut d), d.n);
}
"##,
        r##"[2, 1, 0, 1, 0, 1, 0]
[3, 2, 1, 0]
Some(8) 8
"##,
    );
}

#[test]
fn defaults_of_trait_parameters() {
    both(
        r##"
struct P { i32 x; }
trait A<T, U = T> { void fn a(this, T t, U u); }
impl A<i32> for P { void fn a(this, i32 t, i32 u) { println("{0}", t + u); } }
impl A<i32, bool> for P { void fn a(this, i32 t, bool u) { println("{0} {1}", t, u); } }
trait Scale<By = f64> { f64 fn scaled(this, By by); }
impl Scale for P { f64 fn scaled(this, f64 by) { return (f64)this.x * by; } }
impl Scale<i32> for P { f64 fn scaled(this, i32 by) { return (f64)(this.x * by); } }
f64 fn half<S>(S s) where S : Scale { return s.scaled(0.5); }
void fn main() { p := own P { x = 3 }; p.a(1, 2); p.a(1, true); i32 k = 4; println("{0} {1} {2}", p.scaled(1.5), p.scaled(k), half(p)); }
"##,
        r##"3
1 true
4.5 12 1.5
"##,
    );
}

#[test]
fn default_bodies_with_several_impls() {
    both(
        r##"
struct S { i32 x; }
trait Conv<T> { T fn a(this, T o); T fn b(this, T o) { return this.a(o); } }
impl Conv<i32> for S { i32 fn a(this, i32 o) { return o + 1; } }
impl Conv<f64> for S { f64 fn a(this, f64 o) { return o + 0.5; } }
void fn main() { s := own S { x = 1 }; println("{0} {1}", s.b(5), s.b(5.0)); }
"##,
        r##"6 5.5
"##,
    );
}

#[test]
fn equality_of_slices_lists_and_other_types() {
    both(
        r##"
use std::heap::{List, String};
struct P { i32 x; }
impl Equatable for P { bool fn equals(this, P o) { return this.x == o.x; } }
impl Equatable<i32> for P { bool fn equals(this, i32 o) { return this.x == o; } }
impl Equatable<P> for i32 { bool fn equals(this, P o) { return this == o.x; } }
bool fn same<T, U>(T a, U b) where T : Equatable<U> { return a == b && !(a != b) && a.equals(b); }
bool fn both<T, U>(T a, T a2, U b) where T : Equatable, Equatable<U> { return a == a2 && a.equals(a2) && a == b && a.equals(b); }
bool fn me<T>(T a, T b) where T : Equatable { return a == b && a.equals(b); }
trait Twice<T = Self> { i32 fn both(this, T o); bool fn big(this, T o) { return this.both(o) > 10; } }
impl Twice for i32 { i32 fn both(this, i32 o) { return this + o; } }
impl Twice<P> for i32 { i32 fn both(this, P o) { return this * o.x; } }
void fn main() {
    mut l := own List<i32>::new(); l.extendFromSlice([1, 2, 3]);
    i32[3] a = [1, 2, 3]; i32[] s = &a[0..$];
    println("{0} {1} {2} {3}", s == a[0..$], s == a[0..1], s != a[1..2], a[0..1] == a[0..<2]);
    println("{0} {1} {2} {3}", l == s, l != s, s == l, s != l);
    println("{0} {1} {2} {3}", l == [1, 2, 3], [1, 2] == l, l == a, a == l);
    println("{0} {1} {2}", s == [1, 2, 3], a == s, l[0..1] == [1, 2]);
    println("{0} {1} {2} {3}", l.equals(s), s.equals(l), s.equals(s), l.equals(l));
    mut u := own List<u8>::new(); u.extendFromSlice("ab".bytes());
    println("{0} {1} {2} {3}", u == [97, 98], u == "ab".bytes(), "ab".bytes() == u, u != [98]);
    p := own P { x = 5 };
    println("{0} {1} {2} {3} {4}", p == 5, 5 == p, p != 6, p == P { x = 5 }, p.equals(5));
    println("{0} {1} {2} {3}", same(p, 5), same(p, P { x = 5 }), same(5, 5), same(5, p));
    println("{0} {1} {2} {3}", same(l, s), same(s, l), same(l, l), same(s, s));
    println("{0} {1} {2} {3}", me(s, s), me(l, l), me(p, p), me(3, 3));
    println("{0} {1} {2}", both(p, p, 5), both(l, l, s), both(s, s, l));
    println("{0} {1} {2} {3}", 4.both(5), 4.both(p), 4.big(5), 4.big(p));
    mut t := own List<String>::new(); t.push(own String::from("a")); t.push(own String::from("b"));
    println("{0} {1} {2}", t == t[0..$], t[0..0] == t, t[0..0] == t[1..1]);
}
"##,
        r##"true false true true
true false true false
true false true true
true true true
true true true true
true true true true
true true true true true
true true true true
true true true true
true true true true
true true true
9 20 false true
true false false
"##,
    );
}

#[test]
fn values_taken_by_default_bodies_are_dropped() {
    both(
        r##"
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { print("~{0} ", this.n); } }
struct W { D d; }
trait Z { own W fn w(own this); }
impl Z for D { own W fn w(own this) { return W { d = own this }; } }
trait Y { own W fn y(own this) ; own Self fn me(own this) { return this; } own X<Self> fn x(own this) { return X<Self> { i = own this }; } }
struct X<I> { I i; }
impl Y for D { own W fn y(own this) { mut q := own this; q.n = 5; return W { d = own q }; } }
void fn main() { a := own D { n = 1 }.w(); println("a"); b := own D { n = 2 }.y(); println("b"); c := own D { n = 3 }.me(); println("c"); d := own D { n = 4 }.x(); println("d"); }
"##,
        r##"a
b
c
d
~4 ~3 ~5 ~1 "##,
    );
}

fn errors(src: &str, wanted: &[&str]) {
    let (ok, _, err) = flint(src, true, &[]);
    assert!(!ok, "expected an error");
    for w in wanted {
        assert!(err.contains(w), "missing: {w}\n{err}");
    }
    assert!(!err.contains('\u{2B9}'), "{err}");
}

#[test]
fn wrong_associated_types() {
    errors(
        r#"
struct C { i32 n; }
impl Iterator for C { type Item = i32; Option<i32> fn next(mut this) { return None; } }
void fn f<I>(own I i) where I : Iterator<Item = u8> { }
void fn g<I>(own I i) where I : Iterator<Itm = u8> { }
void fn main() { f(own C { n = 1 }); }
"#,
        &["trait `Iterator` has no associated type `Itm`", "`Item` of `C` is `i32`, but `I` of `f` needs `Iterator<Item = u8>`"],
    );
}

#[test]
fn equality_that_does_not_exist() {
    errors(
        r#"
use std::heap::List;
struct P { i32 x; }
struct Q { i32 x; }
impl Equatable<P> for P { bool fn equals(this, P o) { return this.x == o.x; } }
bool fn same<T, U>(T a, U b) where T : Equatable<U> { return a == b; }
void fn main() {
    p := own P { x = 1 }; q := own Q { x = 1 }; l := own List<i64>::new(); i32[2] a = [1, 2];
    println("{0} {1} {2} {3}", p == q, q == q, same(p, 5), l == a);
}
"#,
        &["cannot apply `==` to `P` and `Q`", "impl Equatable<Q> for P", "operator `==` cannot be used with `Q`", "`P` has `Equatable<P>`, but `T` of `same` needs `Equatable<i32>`", "cannot apply `==` to `std::heap::List<i64>` and `i32[2]`"],
    );
}

#[test]
fn an_impl_for_every_type_stands_alone() {
    let src = "struct P { i32 x; }\nimpl Equatable for P { bool fn equals(this, P o) { return true; } }\nimpl<Q> Equatable<Q> for P { bool fn equals(this, Q o) { return true; } }\nvoid fn main() { }\n";
    errors(src, &["may fit the same arguments"]);
}

#[test]
fn defaults_of_any_type() {
    both(
        r##"
use std::heap::List;
struct P { i32 x; }
trait Total<T = List<Self>> { i32 fn total(this, T others); i32 fn twice(this, T others) { return this.total(others) * 2; } }
impl Total for P { i32 fn total(this, List<P> others) { mut n := this.x; foreach (o in others) { n += o.x; } return n; } }
impl Total<i32> for P { i32 fn total(this, i32 other) { return this.x + other; } }
trait Sum<T = i32[]> { i32 fn sum(this, T v); }
impl Sum for P { i32 fn sum(this, i32[] v) { mut n := this.x; foreach (o in v) { n += o; } return n; } }
trait Two<A = (i32, bool), B = Option<A>, C = A> { void fn two(this, A a, B b, C c) { println("{0} {1}", this.id(), 7); } i32 fn id(this); }
impl Two for P { i32 fn id(this) { return 1; } }
impl Two<u8> for P { i32 fn id(this) { return 2; } }
trait Fold<F = i32 fn(i32, i32), N = i32[3]> { i32 fn fold(this, F f, N n); }
impl Fold for P { i32 fn fold(this, i32 fn(i32, i32) f, i32[3] n) { mut r := this.x; foreach (v in n) { r = f(r, v); } return r; } }
i32 fn viaSum<S>(S s) where S : Sum { return s.sum([7, 8]); }
i32 fn viaTotal<S>(S s, List<S> l) where S : Total { return s.twice(l); }
i32 fn viaInt<S>(S s) where S : Total<i32> { return s.twice(10); }
void fn main() {
    p := own P { x = 1 }; mut l := own List<P>::new(); l.push(own P { x = 5 }); l.push(own P { x = 6 });
    i32 four = 4;
    println("{0} {1} {2} {3}", p.total(l), p.twice(l), p.total(four), p.twice(four));
    println("{0} {1} {2} {3}", p.sum([1, 2]), viaSum(p), viaTotal(p, l), viaInt(p));
    (i32, bool) t = (3, true); u8 b = 9;
    p.two(t, Some(t), t); p.two(b, Some(b), b);
    println("{0}", p.fold(i32 fn(i32 a, i32 b) => a * 2 + b, [1, 2, 3]));
}
"##,
        r##"12 24 5 10
4 16 24 22
1 7
2 7
19
"##,
    );
}

#[test]
fn default_bodies_through_generic_code() {
    both(
        r##"
struct P { i32 x; }
trait Add2<T> { i32 fn add2(this, T o); i32 fn twice(this, T o) { return this.add2(o) * 2; } }
impl Add2<i32> for P { i32 fn add2(this, i32 o) { return this.x + o; } }
impl Add2<bool> for P { i32 fn add2(this, bool o) { return o ? 100 : 0; } }
i32 fn viaInt<S>(S s) where S : Add2<i32> { return s.twice(10); }
i32 fn viaBool<S>(S s) where S : Add2<bool> { return s.twice(true); }
void fn main() { p := own P { x = 1 }; println("{0} {1} {2}", viaInt(p), viaBool(p), p.twice(true)); }
"##,
        r##"22 200 200
"##,
    );
}

#[test]
fn defaults_in_default_bodies_pick_the_right_impl() {
    both(
        r##"
use std::heap::List;
struct P { i32 x; }
struct Bx<T> { T v; }
trait M<T = X, U = i32[2], G = i32 fn(i32, bool), H = &i32[], L = List<(i32, Self)>> { i32 fn go(this, T t, H h) { return this.id() * 10; } i32 fn id(this); }
struct X { i32 k; }
impl M for P { i32 fn id(this) { return 1; } }
impl M<u8> for P { i32 fn id(this) { return 2; } }
impl<T> M for Bx<T> { i32 fn id(this) { return 3; } }
impl<T> M<u8> for Bx<T> { i32 fn id(this) { return 4; } }
i32 fn plain<S>(S s) where S : M { return s.go(X { k = 1 }, &[1, 2]); }
i32 fn small<S>(S s) where S : M<u8> { return s.go(7, &[1]); }
void fn main() {
    p := own P { x = 1 }; b := own Bx<bool> { v = true }; u8 e = 8; x := own X { k = 1 }; i32[1] a = [1]; &i32[] h = &a[0..$];
    println("{0} {1} {2} {3}", p.go(x, h), p.go(e, h), plain(p), small(p));
    println("{0} {1} {2} {3}", b.go(x, h), b.go(e, h), plain(b), small(b));
}
"##,
        r##"10 20 10 20
30 40 30 40
"##,
    );
}

#[test]
fn usize_and_u64_have_their_own_impls() {
    both(
        r##"
use std::heap::List;
trait N { string fn n(this); string fn hi(this) { return this.n(); } }
impl N for usize { string fn n(this) { return "usize"; } }
impl N for u64 { string fn n(this) { return "u64"; } }
impl N for isize { string fn n(this) { return "isize"; } }
impl N for i64 { string fn n(this) { return "i64"; } }
struct Bx<T> { T v; }
string fn g<T>(T x) where T : N { return x.n(); }
string fn h<T>(T x) where T : N { return x.hi(); }
void fn main() { usize a = 1; u64 b = 1; isize c = 1; i64 d = 1; println("{0} {1} {2} {3}", a.n(), b.n(), c.n(), d.n()); println("{0} {1} {2} {3}", g(a), g(b), g(c), g(d)); println("{0} {1} {2} {3}", h(a), h(b), h(c), h(d));
 mut l := own List<usize>::new(); l.push(1); println("{0} {1}", g(l[0]), g(l.len())); foreach (i in 0..<l.len()) { println("{0}", g(i)); } }
"##,
        r##"usize u64 isize i64
usize u64 isize i64
usize u64 isize i64
usize usize
usize
"##,
    );
}

#[test]
fn usize_and_u64_as_trait_arguments() {
    both(
        r##"
struct P { i32 x; }
trait C<T> { i32 fn id(this, T v); i32 fn go(this, T v) { return this.id(v) * 10; } }
impl C<usize> for P { i32 fn id(this, usize v) { return 1; } }
impl C<u64> for P { i32 fn id(this, u64 v) { return 2; } }
i32 fn f<S, T>(S s, T v) where S : C<T> { return s.go(v); }
void fn main() { p := own P { x = 1 }; usize a = 1; u64 b = 1; println("{0} {1} {2} {3}", p.go(a), p.go(b), f(p, a), f(p, b)); }
"##,
        r##"10 20 10 20
"##,
    );
}

#[test]
fn impl_parameters_inside_trait_arguments() {
    both(
        r##"
struct G<T> { T v; i32 k; }
struct H<T> { T v; }
struct A { i32 x; }
struct W<T> { T v; }
trait Mix<T> { i32 fn mix(this, T o) { return this.id() * 1000; } i32 fn id(this); }
impl<T> Mix<G<T>> for A { i32 fn id(this) { return 1; } }
impl<T> Mix<H<T>> for A { i32 fn mix(this, H<T> o) { return 22; } i32 fn id(this) { return 2; } }
impl<T> Mix<T[]> for A { i32 fn id(this) { return 3; } i32 fn mix(this, T[] o) { return (i32)o.len; } }
impl<T, usize N> Mix<T[N]> for A { i32 fn id(this) { return 4; } i32 fn mix(this, T[N] o) { return 400 + (i32)N; } }
impl<T> Mix<(T, i32)> for A { i32 fn id(this) { return 5; } i32 fn mix(this, (T, i32) o) { return o.1; } }
impl<T, U> Mix<G<U>> for W<T> { i32 fn id(this) { return 6; } }
impl<U, T> Mix<H<U>> for W<T> where U : Copy { i32 fn id(this) { return 7; } i32 fn mix(this, H<U> o) { return 77; } }
impl<T> Mix<G<T>> for i32 { i32 fn id(this) { return this; } i32 fn mix(this, G<T> o) { return this * o.k; } }
impl<T, U> Mix<G<U>> for T[] { i32 fn id(this) { return (i32)this.len; } i32 fn mix(this, G<U> o) { return 500 + (i32)this.len + o.k; } }
impl<P, Q, C> Mix<G<C>> for (P, Q) { i32 fn id(this) { return 9; } i32 fn mix(this, G<C> o) { return 9 + o.k; } }
impl<T, usize N, U> Mix<G<U>> for T[N] { i32 fn id(this) { return (i32)N; } i32 fn mix(this, G<U> o) { return 50 + (i32)N + o.k; } }
i32 fn both<S, T>(S s, T t) where S : Mix<T> { return s.mix(t); }
i32 fn viag<S, T>(S s, G<T> t) where S : Mix<G<T>> { return s.mix(t); }
void fn main() {
    a := own A { x = 1 }; g := own G<string> { v = "s", k = 5 }; h := own H<u8> { v = 3 }; w := own W<bool> { v = true };
    i32[3] ar = [1, 2, 3]; &i32[] sl = &ar[0..1]; t := (true, 8); i32 n = 4;
    println("{0} {1} {2} {3} {4}", a.mix(g), a.mix(h), a.mix(*sl), a.mix(ar), a.mix(t));
    println("{0} {1} {2}", w.mix(g), w.mix(h), n.mix(g));
    println("{0} {1} {2}", ar.mix(g), ar[0..1].mix(g), t.mix(g));
    println("{0} {1} {2} {3}", both(a, g), both(a, h), both(a, ar), both(a, t));
    println("{0} {1} {2}", both(w, g), both(w, h), both(n, g));
    println("{0} {1}", both(ar, g), both(t, g));
    println("{0} {1} {2}", viag(a, g), viag(w, g), viag(n, g));
}
"##,
        r##"1000 22 2 403 8
6000 77 20
58 507 14
1000 22 403 8
6000 77 20
58 14
1000 6000 20
"##,
    );
}

#[test]
fn matrices_and_lists_as_trait_arguments() {
    both(
        r##"
use std::heapless::List;
struct G<T> { T v; i32 k; }
struct A { i32 x; }
trait Mix<T> { i32 fn mix(this, T o); }
impl<T> Mix<G<T>> for A where T : Printable { i32 fn mix(this, G<T> o) { println("g {0}", o.v); return this.x + o.k; } }
impl Mix<i32> for A { i32 fn mix(this, i32 o) { return this.x + o; } }
impl<T, usize N> Mix<List<T, N>> for A { i32 fn mix(this, List<T, N> o) { return this.x + (i32)(o.len() * 100 + N); } }
i32 fn go<S>(S s) where S : Mix<G<bool>> { return s.mix(G<bool> { v = true, k = 7 }); }
i32 fn go2<S, T>(S s, T t) where S : Mix<T> { return s.mix(t); }
impl<T> Mul<G<T>> for A { type Output = i32; i32 fn mul(this, G<T> g) { return this.x * g.k; } }
struct M<usize R, usize C> { f32[R][C] v; }
impl<usize R, usize C> Mul<f32> for M<R, C> { type Output = M<R, C>; own M<R, C> fn mul(this, f32 k) { mut m := own M<R, C> { v = this.v.copy() }; foreach (r in 0..<R) { foreach (c in 0..<C) { m.v[r][c] = m.v[r][c] * k; } } return m; } }
impl<usize R, usize C> Mul<M<R, C>> for f32 { type Output = M<R, C>; own M<R, C> fn mul(this, M<R, C> m) { return m * this; } }
void fn main() {
    a := own A { x = 1 }; g := own G<string> { v = "s", k = 5 };
    mut l := own List<u8, 4>::new(); l.push(1);
    println("{0} {1} {2}", a.mix(g), a.mix(3), a.mix(l));
    println("{0}", go(a)); println("{0} {1} {2}", go2(a, 4), go2(a, g), go2(a, l));
    println("{0}", a * g);
    m := own M<2, 3> { v = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]] };
    t := 2.0 * m; println("{0}", t.v[1][2]);
    f32 k = 3.0; u := k * m; println("{0}", u.v[0][1]);
}
"##,
        r##"g s
6 4 105
g true
8
g s
5 6 105
5
12
6
"##,
    );
}

#[test]
fn operators_with_impl_parameters_in_trait_arguments() {
    both(
        r##"
struct G<T> { T v; }
copy struct C2<T> where T : Copy { T v; }
struct A { i32 x; }
trait Conv<T> { type Out; own Out fn conv(this, T o); }
impl<T> Conv<G<T>> for A where T : Copy { type Out = (T, i32); (T, i32) fn conv(this, G<T> o) { return (o.v, this.x); } }
impl Conv<bool> for A { type Out = i32; i32 fn conv(this, bool o) { return 7; } }
own S::Out fn run<S, T>(S s, T t) where S : Conv<T> { return s.conv(t); }
impl<T> Equatable<G<T>> for A where T : Printable { bool fn equals(this, G<T> o) { return o.v.toString() == this.x.toString(); } }
impl<T> Equatable<C2<T>> for i32 where T : Copy { bool fn equals(this, C2<T> o) { return this == 3; } }
impl<T> AddAssign<C2<T>> for A where T : Copy { void fn addAssign(mut this, C2<T> o) { this.x = this.x + 10; } }
impl AddAssign<i32> for A { void fn addAssign(mut this, i32 o) { this.x = this.x + o; } }
bool fn same<S, T>(S s, T t) where S : Equatable<T> { return s == t; }
impl<T> Shl<G<T>> for i32 { type Output = i32; i32 fn shl(this, G<T> o) { return this * 1000; } }
impl<T> Sub<C2<T>> for A where T : Copy { type Output = A; own A fn sub(this, C2<T> o) { return A { x = this.x - 1 }; } }
own A fn less(A a, C2<u8> c) { return a - c; }
void fn main() {
    mut a := own A { x = 5 }; g := own G<i32> { v = 5 }; h := own G<bool> { v = true }; c := C2<u8> { v = 3 };
    println("{0} {1} {2}", run(a, g), run(a, h), run(a, false));
    println("{0} {1} {2} {3}", a == g, a != g, a == h, a != h);
    println("{0} {1} {2}", 3 == c, 4 == c, 4 != c);
    println("{0} {1}", same(a, g), same(3, c));
    a += c; println("{0}", a.x); a += 2; a += c; println("{0}", a.x); a++; println("{0}", a.x);
    println("{0} {1}", 1 << g, 1 << 3);
    b := a - c; println("{0} {1}", b.x, less(b, c).x);
}
"##,
        r##"(5, 5) (true, 5) 7
true false false true
true false true
true true
15
27
28
1000 8
27 26
"##,
    );
}

#[test]
fn slices_equal_heapless_lists() {
    both(
        r##"
use std::heapless;
use std::heap::List;
bool fn same<S, T>(S s, T t) where S : Equatable<T> { return s == t; }
void fn main() {
    mut l := own heapless::List<i32, 4>::new(); l.push(1); l.push(2);
    mut h := own List<i32>::new(); h.push(1); h.push(2);
    a := [1, 2]; &i32[] s = &a[0..1]; b := [1, 2, 3];
    println("{0} {1} {2} {3}", *s == l, l == *s, *s != l, b[0..2] == l);
    println("{0} {1} {2} {3}", a == l, l == a, b == l, [1, 2] == l);
    println("{0} {1} {2}", *s == h, h == a, a[0..1].equals(l));
    println("{0} {1}", same(l, *s), a[0..<1] == l);
}
"##,
        r##"true true false false
true true false true
true true true
true false
"##,
    );
}

#[test]
fn numbers_on_the_left_of_operators() {
    both(
        r##"
copy struct V { f32 a; }
impl Mul<V> for f32 { type Output = V; V fn mul(this, V o) { return V { a = this * o.a }; } }
void fn main() { v := V { a = 2.0 }; println("{0}", (2.0 * v).a); f32 k = 3.0; println("{0}", (k * v).a); println("{0}", k.mul(v).a); }
"##,
        r##"4
6
6
"##,
    );
}

#[test]
fn operator_results_are_returned() {
    both(
        r##"
struct V { f32 a; }
impl Mul<f32> for V { type Output = V; own V fn mul(this, f32 o) { return V { a = this.a * o }; } }
own V fn f(V a) { return a * 2.0; }
void fn main() { v := own V { a = 2.0 }; println("{0}", f(v).a); w := v * 3.0; println("{0}", w.a); }
"##,
        r##"4
6
"##,
    );
}

#[test]
fn impls_that_overlap_are_errors() {
    let g = "struct G<T> { T v; } struct A { i32 x; } trait Mix<T> { i32 fn mix(this, T o); }\n";
    let two = |a: &str, b: &str| format!("{g}{a}\n{b}\nvoid fn main() {{ }}");
    let one = |x: &str| format!("impl<T> Mix<{x}> for A {{ i32 fn mix(this, {x} o) {{ return 1; }} }}");
    errors(&two(&one("G<T>"), "impl Mix<G<bool>> for A { i32 fn mix(this, G<bool> o) { return 1; } }"), &["already has an `impl` of `Mix` that may fit the same arguments"]);
    errors(&two(&one("G<T>"), &one("T")), &["already has an `impl` of `Mix` that may fit the same arguments"]);
    errors(
        &two("impl<T> Equatable<T> for A { bool fn equals(this, T o) { return true; } }", "impl Equatable for A { bool fn equals(this, A o) { return true; } }"),
        &["already has an `impl` of `Equatable` that may fit the same arguments"],
    );
    errors(&two("impl<T, U> Mix<T> for i32 { i32 fn mix(this, T o) { return 1; } }", ""), &["cannot have any"]);
    errors(
        "struct G<T> { T v; } struct A { i32 x; } trait Mix<T> { i32 fn mix(this, T o); }
impl<T> Mix<G<T>> for u8 where T : Copy { i32 fn mix(this, G<T> o) { return 1; } }
void fn need<S>(S s) where S : Mix<G<A>> { }
void fn main() { u8 u = 1; g := own G<A> { v = A { x = 2 } }; u.mix(g); need(u); }",
        &["does not have the trait `Copy`, which `T` of method `mix` needs", "but `S` of `need` needs `Mix<G<A>>`"],
    );
}

/// `wire.next<A>()`: the type arguments of a method, as Rust's `next::<A>()`.
#[test]
fn type_arguments_of_methods() {
    let common = r##"
use std::heap::List;
trait Make { own Self fn make(i32 n); string fn name(); }
struct A { i32 v; }
struct B { i32 v; }
impl Make for A { own A fn make(i32 n) { return A { v = n }; } string fn name() { return "A"; } }
impl Make for B { own B fn make(i32 n) { return B { v = n * 2 }; } string fn name() { return "B"; } }
struct Wire { i32 n; }
impl Wire {
    own Option<T> fn next<T>(mut this) where T : Make { this.n += 1; return Some(own T::make(this.n)); }
    string fn who<T>(this) where T : Make { return T::name(); }
    string fn two<T, U>(this) where T : Make where U : Make { return U::name(); }
    i32 fn plain(this) { return this.n; }
    own T fn build<T>(i32 n) where T : Make { return T::make(n); }
    i32 fn size<usize N>(this) { return (i32)N; }
    T fn same<T>(this, T x) where T : Copy { return x; }
}
struct Bag<T> { T item; }
impl<T> Bag<T> { string fn of<U>(T x) where U : Make { return U::name(); } string fn alike<U>(this) where U : Make { return U::name(); } }
enum Shape { Dot, Line(i32) }
impl Shape { string fn kind<T>() where T : Make { return T::name(); } string fn me<T>(this) where T : Make { return T::name(); } }
trait Source { own T fn get<T>(this) where T : Make; own T fn stat<T>(i32 n) where T : Make; }
impl Source for Wire { own T fn get<T>(this) where T : Make { return T::make(this.n); } own T fn stat<T>(i32 n) where T : Make { return T::make(n); } }
own T fn deep<S, T>(S s) where S : Source where T : Make { return s.get<T>(); }
i32 fn useIt<S>(S s) where S : Source { a := own s.get<A>(); b := own S::stat<B>(5); return a.v + b.v; }
i32 fn thru<usize K>(Wire w) { return w.size<K>() + w.size<1>(); }
struct Cmp { i32 a; i32 size; }
void fn pair(bool a, bool b) { println("{0} {1}", a, b); }
"##;
    both(
        &format!(
            "{common}{}",
            r##"void fn main() {
    mut w := own Wire { n = 1 };
    m := own w.next<A>().unwrap();
    k := own w.next<B>().unwrap();
    println("{0} {1}", m.v, k.v);
    println("{0} {1} {2}", w.who<A>(), w.who<B>(), w.two<A, B>());
    println("{0} {1}", w.same<u8>(5), w.same<i64>(7));
    println("{0} {1} {2}", Wire::build<B>(4).v, w.size<7>(), thru<4>(w));
    b := own Bag<i32> { item = 3 };
    println("{0} {1} {2}", b.alike<A>(), Bag<i32>::of<A>(3), Bag::of<B>(3));
    println("{0} {1}", Shape::kind<A>(), (Shape::Dot).me<B>());
    println("{0} {1} {2}", useIt(w), deep<Wire, B>(w).v, (w as Source).get<A>().v);
    if (w.who<A>() == "A") { println("yes"); }
    // Comparisons stay comparisons.
    c := own Cmp { a = 1, size = 2 };
    d := 5;
    pair(c.a < c.size, d > (c.a));
    pair(c.size < c.a, d > (c.a));
    println("{0} {1}", c.size < 3, c.a < 8 >> (1));
}
"##
        ),
        "2 6\nA B B\n5 7\n8 7 5\nA A B\nA B\n13 6 3\nyes\ntrue true\nfalse true\ntrue true\n",
    );
    let bad = |line: &str, wanted: &str| errors(&format!("{common}void fn main() {{ mut w := own Wire {{ n = 1 }}; {line} }}"), &[wanted]);
    bad("w.plain<A>();", "method `plain` has no type parameters");
    bad("w.n.toString<A>();", "method `toString` has no type parameters");
    bad("println(\"{0}\", w.two<A>());", "method `two` takes 2 type argument(s), but 1 were given");
    bad("println(\"{0}\", w.who<string>());", "`string` does not have the trait `Make`, which `T` of method `who` needs");
    bad("println(\"{0}\", w.same<u8>(\"a\"));", "mismatched types");
    bad("s := own Shape::Line<i32>(3);", "`Shape::Line` has no type parameters");
}

/// The type of an array is found from all its values, also when the first is `None`.
#[test]
fn arrays_that_start_with_none() {
    both(
        r##"
use std::heap::List;
void fn show(Option<i32>[] v) { foreach (x in v) { match (x) { Some(n) => { print("{0} ", n); } None => { print("- "); } } } println("."); }
usize fn count(i32[] v) { return v.len; }
struct Noisy { i32 n; }
impl Drop for Noisy { void fn drop(mut this) { println("drop {0}", this.n); } }
void fn main() {
    a := [None, Some(3)];
    show(a);
    show([None, None, Some(4)]);
    show([None, None]);
    show([None; 3]);
    show([]);
    l := own List<Option<i32>>::of([None, Some(3)]);
    println("{0} {1}", l.len(), count([]));
    o := own [None, Some(Noisy { n = 7 })];
    println("{0} {1}", o[0].isNone(), o[1].isSome());
}
"##,
        "- 3 .\n- - 4 .\n- - .\n- - - .\n.\n2 0\ntrue true\ndrop 7\n",
    );
    errors("void fn main() { a := [None, None]; }", &["cannot tell what `T` is"]);
}
