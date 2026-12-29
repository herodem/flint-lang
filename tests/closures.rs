//! Tests of closures: lambdas that use variables of the function around them,
//! `move`, and the traits `Fn`, `FnMut`, `FnOnce`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint <args>` on a file with `src`. Returns (success, stdout, stderr without colors).
fn flint(args: &[&str], src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_closure_test_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).arg(&path).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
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

/// The program prints `expected` in the interpreter and as a native program.
fn prints(src: &str, expected: &str) {
    for args in [&["run", "--interp"][..], &["run"][..]] {
        let (ok, out, err) = flint(args, src);
        assert!(ok, "{args:?} failed:\n{err}");
        assert!(!err.contains("not yet supported"), "not compiled natively:\n{err}");
        assert_eq!(out, expected, "{args:?}");
    }
}

/// The program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint(&["check"], &format!("{PRE}{src}"));
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

/// Used by the programs with an error.
const PRE: &str = r#"use std::heap::{String, List};
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { } }
impl D { void fn eat(own this) { } void fn show(this) { } }
void fn rd<F>(F f) where F : void Fn() { f(); }
void fn mt<F>(mut F f) where F : void FnMut() { f(); }
void fn on<F>(own F f) where F : void FnOnce() { f(); }
void fn pl(void fn() f) { f(); }
void fn noop() { }
"#;

#[test]
fn fn_traits_and_generic_functions() {
    prints(
        r#"use std::heap::List;
i32 fn count<F>(i32[] items, F test) where F : bool Fn(i32) {
    mut n := 0;
    foreach (x in items) { if (test(x)) { n += 1; } }
    return n;
}
void fn each<F>(i32[] items, mut F action) where F : void FnMut(i32) {
    foreach (x in items) { action(x); }
}
own String fn once<F>(own F f) where F : own String FnOnce() { return f(); }
bool fn odd(i32 x) { return x % 2 == 1; }
own List<U> fn map<T, U, F>(T[] items, F f) where F : own U Fn(T) {
    mut out := own List<U>::new();
    foreach (x in items) { out.push(own f(x)); }
    return out;
}
struct Button<F> where F : void Fn() { F onClick; }
impl<F> Button<F> { void fn press(this) { this.onClick(); (this.onClick)(); } }
void fn main() {
    limit := 10;
    items := [5, 11, 20, 3];
    isBig := bool fn(i32 x) => x > limit;
    println("{0} {1}", isBig(5), isBig(12));
    mut count1 := 0;
    mut add := void fn() => { count1 += 1; };
    add(); add();
    println("{0}", count1);
    println("{0} {1} {2} {3}", count(items, bool fn(i32 x) => x > limit), count(items, isBig), count(items, odd), count(items, bool fn(i32 x) => x > 4));
    mut sum := 0;
    mut addTo := void fn(i32 x) => { sum += x; };
    each(items, mut addTo);
    println("{0}", sum);
    each(items, void fn(i32 x) => { sum -= x; });
    println("{0}", sum);
    name := own String::from("Jan");
    hello := move void fn() => { println("Hello {0}", name); };
    hello(); hello();
    text := own String::from("text");
    println("{0}", once(own String fn() => text));
    pre := own String::from("n=");
    l := own map(items, own String fn(i32 x) => string::format("{0}{1}", pre, x));
    foreach (s in l) { println("{0}", s); }
    b := own Button { onClick = void fn() => { println("click {0}", pre); } };
    b.press();
    b.onClick();
}
"#,
        r#"false true
2
2 2 3 3
39
0
Hello Jan
Hello Jan
text
n=5
n=11
n=20
n=3
click n=
click n=
click n=
"#,
    );
}

#[test]
fn drops_moves_and_nesting() {
    prints(
        r#"use std::heap::{List, Box};
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.id); } }
impl D { void fn eat(own this) { println("eat {0}", this.id); } void fn show(this) { println("show {0}", this.id); } }
void fn runOnce<F>(own F f) where F : void FnOnce() { println("before"); f(); println("after"); }
void fn twice<F>(mut F f) where F : void FnMut() { f(); f(); }
void fn read<F>(F f) where F : void Fn() { f(); f(); }
own F fn id<F>(own F f) where F : void Fn() { return f; }
i32 fn apply<T, F>(T x, F f) where F : i32 Fn(T) { return f(x); }
i32 fn deep(i32 n) { return apply(n, i32 fn(i32 a) => apply(a, i32 fn(i32 b) => a * 100 + b + n)); }
struct Counter { i32 n; }
impl Counter {
    void fn addAll(mut this, i32[] xs) { xs.forAll(void fn(i32 x) => { this.n += x; }); }
    i32 fn sum(this, i32[] xs) { mut s := 0; xs.forAll(void fn(i32 x) => { s += x * this.n; }); return s; }
}
trait All<T> { void fn forAll<F>(this, mut F f) where F : void FnMut(T); }
impl All<i32> for i32[] { void fn forAll<F>(this, mut F f) where F : void FnMut(i32) { foreach (x in this) { f(x); } } }
void fn main() {
    a := own D { id = 1 };
    runOnce(move void fn() => { a.show(); });
    println("-- once moved in body");
    b := own D { id = 2 };
    runOnce(void fn() => { b.eat(); });
    println("-- direct");
    c := own D { id = 3 };
    f := void fn() => { c.eat(); };
    f();
    println("-- never called");
    {
        d := own D { id = 4 };
        g := move void fn() => { d.show(); };
        println("end block");
    }
    println("-- fn kind given to once var");
    e := own D { id = 5 };
    h := own id(move void fn() => { e.show(); });
    h(); h();
    runOnce(own h);
    println("-- mut");
    mut n := 0;
    mut inc := move i32 fn() => { n += 1; return n; };
    println("{0} {1} {2}", inc(), inc(), n);
    twice(void fn() => { n += 10; });
    println("{0}", n);
    mut l := own List<i32>::new();
    twice(void fn() => { x := (i32)l.len(); l.push(x); });
    println("{0}", l.len());
    println("{0}", deep(3));
    mut k := own Counter { n = 1 };
    k.addAll([1, 2, 3]);
    println("{0} {1}", k.n, k.sum([1, 2]));
    mut fs := own List<i32>::new();
    foreach (i in 0..2) { q := move i32 fn() => i * 10; fs.push(q()); }
    foreach (x in fs) { println("{0}", x); }
    read(void fn() => { println("lit"); });
    println("-- fnmut nested");
    mut t := 0;
    mut outer := void fn() => { mut inner := void fn() => { t += 5; }; inner(); inner(); };
    outer(); outer();
    println("{0}", t);
    p := own D { id = 6 };
    z := move void fn() => { w := move void fn() => { p.eat(); }; println("in"); w(); };
    z();
    println("end main");
}
"#,
        r#"before
show 1
drop 1
after
-- once moved in body
before
eat 2
drop 2
after
-- direct
eat 3
drop 3
-- never called
end block
drop 4
-- fn kind given to once var
show 5
show 5
before
show 5
drop 5
after
-- mut
1 2 0
20
2
306
7 21
0
10
20
lit
lit
-- fnmut nested
20
in
eat 6
drop 6
end main
"#,
    );
}

#[test]
fn struct_fields_params_and_copies() {
    prints(
        r#"use std::heap::{List, Box};
struct P { string name; i32 hp; }
struct Map<F, T, U> where F : own U Fn(T) { F f; T first; }
impl<F, T, U> Map<F, T, U> { own U fn run(this) { return this.f(this.first); } }
own String fn show2<F>(F f) where F : own String Fn(i32, string) { return f(3, "x"); }
own String fn plain(i32 a, string b) { return string::format("{0}/{1}", a, b); }
&'a T fn pick<T, F>(&'a T[] xs, F f) where F : bool Fn(T) { mut i := 0; while (!f(xs[i])) { i += 1; } return &xs[i]; }
void fn fill<F>(mut i32[] xs, F f) where F : i32 Fn(usize) { mut i := (usize)0; while (i < xs.len) { xs[i] = f(i); i += 1; } }
void fn bump(mut i32 v, mut P p) {
    mut add := void fn(i32 k) => { v += k; p.hp += k; };
    add(1); add(2);
    mut add2 := move void fn() => { v += 100; p.hp += 100; };
    add2();
}
own List<U> fn conv<T, U, F>(T[] xs, F f) where F : own U Fn(T) {
    mut out := own List<U>::new();
    foreach (x in xs) { out.push(own f(x)); }
    return out;
}
void fn gen<T>(T x) where T : Printable {
    f := void fn() => { println("gen {0}", x); };
    f();
    g := i32 fn(i32 a) => a + 1;
    println("{0}", g(1));
}
i32 fn sizes<T>(T x) where T : Printable { h := void fn(T y) => { println("y {0}", y); }; h(x); return 0; }
own Result<i32, String> fn tryIt<F>(F f) where F : own Result<i32, String> Fn() { r := own f(); return r; }
void fn main() {
    m := own Map { f = own String fn(i32 x) => string::format("<{0}>", x), first = 4 };
    println("{0}", m.run());
    k := 7;
    m2 := own Map { f = i32 fn(i32 x) => x * k, first = 4 };
    println("{0}", m2.run());
    println("{0} {1}", show2(plain), show2(own String fn(i32 a, string b) => string::format("{0}{1}{2}", a, b, k)));
    ps := own [P { name = "a", hp = 1 }, P { name = "b", hp = 20 }];
    println("{0}", pick(&ps, bool fn(P p) => p.hp > k).name);
    mut arr := [0; 5];
    fill(mut arr, i32 fn(usize i) => (i32)i * k);
    println("{0}", arr);
    mut v := 1; mut p := own P { name = "z", hp = 5 };
    bump(mut v, mut p);
    println("{0} {1}", v, p.hp);
    s := arr[1..3];
    t := "txt";
    q := move void fn() => { println("{0} {1} {2}", s, t, s.len); };
    q();
    own2 := own P { name = "own", hp = 3 };
    r := own2;
    q2 := move void fn() => { println("{0}", r.name); };
    q2();
    println("{0}", own2.name);
    gen(1); gen("str"); sizes(1); sizes("s"); sizes(2.5);
    l := own conv([1, 2], own String fn(i32 x) => string::format("n{0}", x + k));
    foreach (x in l) { println("{0}", x); }
    c := i32 fn(i32 x) => x + k;
    d := c;
    e := i32 fn(i32 x) => c(x) + d(x);
    println("{0} {1}", d(1), e(1));
    arr2 := [c, c];
    println("{0}", arr2[1](5));
    tup := (c, 1);
    println("{0}", (tup.0)(5));
    opt := Some(5);
    match (opt) { Some(o) => { w := i32 fn() => o + k; println("{0}", w()); } None => {} }
    foreach (mut x in arr) { mut z := void fn() => { x += 1; }; z(); }
    println("{0}", arr);
    mut last := 0;
    for (mut i := 0; i < 3; i++) { mut z := void fn() => { last = last * 10 + i; }; z(); }
    println("{0}", last);
    println("{0}", (i32 fn(i32 x) => x + k)(1));
    println("{0}", (own String fn() => string::format("a{0}", k))());
}
"#,
        r#"<4>
28
3/x 3x7
b
[0, 7, 14, 21, 28]
104 108
[7, 14, 21] txt 3
own
own
gen 1
2
gen str
2
y 1
y s
y 2.5
n8
n9
8 16
12
12
12
[1, 8, 15, 22, 29]
12
8
a7
"#,
    );
}

#[test]
fn generic_types_try_match_and_borrows() {
    prints(
        r#"use std::heap::{List, Box, String};
enum Shape { Circle(f64), Named(String), Empty }
struct Btn<F> where F : void FnMut(i32) { F on; i32 n; }
impl<F> Btn<F> { void fn click(mut this) { this.n += 1; n := this.n; this.on(n); } }
struct Task<F> where F : own String FnOnce() { F run; }
impl<F> Task<F> { own String fn go(own this) { return this.run(); } }
struct Stack<T> { List<T> items; }
impl<T> Stack<T> {
    own Stack<T> fn new() { return Stack { items = own List<T>::new() }; }
    void fn each<F>(this, F f) where F : void Fn(T) { foreach (x in this.items) { f(x); } }
    void fn change<F>(mut this, F f) where F : void Fn(mut T) { mut i := (usize)0; while (i < this.items.len()) { f(mut this.items[i]); i += 1; } }
    own Stack<U> fn map<U, F>(this, F f) where F : own U Fn(T) {
        mut out := own Stack<U>::new();
        this.each(void fn(T x) => { });
        foreach (x in this.items) { out.items.push(own f(x)); }
        return out;
    }
    i32 fn countIf<F>(this, F f) where F : bool Fn(T) { g := i32 fn(T x) => f(x) ? 1 : 0; mut n := 0; foreach (x in this.items) { n += g(x); } return n; }
}
Result<i32, string> fn parseAll(string s) {
    f := Result<i32, string> fn(i32 add) => { v := try i32::parse(s); return Ok(v + add); };
    a := try f(1);
    return Ok(a * 2);
}
own U fn compose<A, B, U, F, G>(A a, F f, G g) where F : own B Fn(A) where G : own U Fn(B) { return g(f(a)); }
i32 fn total<usize N>(i32[N] a) { mut s := 0; f := i32 fn(i32 x) => x + (i32)a.len; foreach (x in a) { s += f(x); } return s; }
void fn swapDo<F>(mut F f) where F : void FnMut() { mut g := void fn() => { f(); f(); }; g(); g(); }
void fn main() {
    mut log := own String::new();
    mut b := own Btn { on = void fn(i32 n) => { log += "c"; }, n = 0 };
    b.click(); b.click();
    println("{0}", b.n); println("{0}", log);
    nm := own String::from("task");
    t := own Task { run = own String fn() => nm };
    println("{0}", t.go());
    mut st := own Stack<i32>::new();
    st.items.push(3); st.items.push(4); st.items.push(5);
    st.each(void fn(i32 x) => { println("e{0}", x); });
    lim := 3;
    st.change(void fn(mut i32 x) => { x += lim; });
    println("{0}", st.countIf(bool fn(i32 x) => x > 6));
    names := own st.map(own String fn(i32 x) => string::format("no{0}", x));
    names.each(void fn(String s) => { println("{0}", s); });
    println("{0}", names.countIf(bool fn(String s) => s.len() > 1));
    match (parseAll("20")) { Ok(v) => { println("{0}", v); } Err(e) => { println("{0}", e); } }
    match (parseAll("x")) { Ok(v) => { println("{0}", v); } Err(e) => { println("err"); } }
    println("{0}", compose(4, i32 fn(i32 x) => x * lim, own String fn(i32 y) => string::format("={0}", y)));
    println("{0}", total([1, 2, 3]));
    mut c := 0;
    swapDo(void fn() => { c += 1; });
    println("{0}", c);
    sh := own Shape::Named(own String::from("sq"));
    area := void fn() => { match (sh) { Shape::Circle(r) => { println("{0}", r); } Shape::Named(n) => { println("n {0} {1}", n, lim); } Shape::Empty => { } } };
    area(); area();
    bx := own Box<i32>::new(9);
    gb := i32 fn() => *bx + 1;
    println("{0}", gb());
    x1 := own String::from("p");
    first := String fn() => x1;
    println("{0}", first().len());
    longer := string fn(string z) => z;
    println("{0}", longer("zz"));
    fb := own Box::new(move i32 fn() => lim * 2);
    println("{0}", (*fb)());
    mut fl := own List<String>::new();
    foreach (i in 1..3) { fl.push(own mk(i)); }
    r := &lim;
    rr := i32 fn() => *r + 1;
    println("{0}", rr());
    mut z := 5;
    pz := &mut z;
    mut ch := void fn() => { *pz += 1; };
    ch(); ch();
    println("{0}", z);
    cc := rr.copy();
    println("{0}", cc());
}
own String fn mk(i32 i) { f := own String fn() => string::format("m{0}", i); return f(); }
"#,
        r#"2
cc
task
e3
e4
e5
2
no6
no7
no8
3
42
err
=12
15
4
n sq 3
n sq 3
10
1
zz
6
4
7
4
"#,
    );
}

#[test]
fn who_cleans_up() {
    prints(
        r#"use std::heap::{List, String};
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.id); } }
struct Two { D a; D b; }
own D fn mk(i32 i) { return D { id = i }; }
i32 fn idOf(D d) { return d.id; }
void fn on<F>(own F f) where F : void FnOnce() { }
const i32 LIM = 5;
static i32 total = 0;
i32 fn viaFn(i32 fn(i32) f) { return f(1); }
own F fn pass<F>(own F f) where F : i32 Fn(i32) { return f; }
own List<T> fn listOf<T>(T x) where T : Copy { mut l := own List<T>::new(); l.push(x); return l; }
void fn main() {
    const i32 K = 4;
    c := i32 fn(i32 x) => x * K + LIM;
    println("{0}", c(2));
    println("{0}", viaFn(i32 fn(i32 x) => x + LIM));
    // never called but dropped
    a := own mk(1);
    on(move void fn() => { println("{0}", idOf(a)); });
    println("x");
    // only the used part of a struct is taken (like Rust 2021)
    t := own Two { a = own mk(2), b = own mk(3) };
    f := void fn() => { q := own t.a; println("took {0}", q.id); };
    f();
    println("y");
    // closure in a loop, taken every time
    mut l := own List<D>::new();
    foreach (i in 10..11) { d := own mk(i); g := void fn() => { l.push(own d); }; g(); }
    println("{0}", l.len());
    // reassign captured owner
    mut s := own mk(20);
    mut r := void fn() => { s = own mk(21); println("set"); };
    r(); r();
    println("{0}", s.id);
    // move captured & reassign inside
    mut u := move void fn() => { s = own mk(30); };
    u();
    println("z");
    // closure copied into a struct array, plain fn conv
    h := pass(i32 fn(i32 x) => x + K);
    println("{0}", h(1));
    // list of closures of one type
    mut fs := own listOf(h); fs.push(h);
    foreach (x in fs) { println("{0}", x(2)); }
    // conditional move
    v := own mk(40);
    w := move void fn() => { println("w {0}", idOf(v)); };
    if (K > 3) { on(own w); }
    println("end");
}
"#,
        r#"13
6
drop 1
x
took 2
drop 2
y
2
drop 20
set
drop 21
set
21
drop 21
z
5
6
6
drop 40
end
drop 30
drop 10
drop 11
drop 3
"#,
    );
}

#[test]
fn example_runs_the_same() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/closures.fl")).unwrap();
    prints(&src, r#"false true
2
2
3
39
79
Hello Jan
text
5 kg
11 kg
20 kg
3 kg
[Save]
saved 79
"#);
}

#[test]
fn borrowing_rules() {
    check_err(r#"void fn main() { d := own D { id = 1 }; f := move void fn() => { d.show(); }; f(); d.show(); }"#, &[r#"`d` was given away"#]);
    check_err(r#"void fn main() { d := own D { id = 1 }; f := void fn() => { d.eat(); }; f(); f(); }"#, &[r#"`f` gives away a value it uses, so it can be called only once"#]);
    check_err(r#"void fn main() { mut n := 1; f := void fn() => { println("{0}", n); }; n = 2; f(); }"#, &[r#"cannot change `n` because it is borrowed"#]);
    check_err(r#"void fn main() { mut n := 1; mut f := void fn() => { n += 1; }; mut g := void fn() => { n += 2; }; f(); g(); }"#, &[r#"already lent for changing"#]);
    check_err(r#"void fn main() { mut n := 1; mut f := void fn() => { n += 1; }; println("{0}", n); f(); }"#, &[r#"cannot use `n` because it is lent for changing"#]);
    check_err(r#"void fn main() { d := own D { id = 1 }; foreach (i in 0..3) { on(void fn() => { d.eat(); }); } }"#, &[r#"`d` may have been given away"#]);
    check_err(r#"void fn main() { d := own D { id = 1 }; f := void fn() => { d.eat(); }; on(own f); f(); }"#, &[r#"`f` was given away"#]);
    check_err(r#"void fn main() { i32 x; f := void fn() => { println("{0}", x); }; f(); }"#, &[r#"`x` is used before it gets a value"#]);
    check_err(r#"void fn main() { mut a := own String::from("q"); f := string fn() => a; r := f(); a.append("z"); println("{0}", r); }"#, &[r#"because it is borrowed"#]);
    check_err(r#"void fn main() { mut s := own String::from("a"); p := mut s; mut f := move void fn() => { p.append("b"); }; s.append("c"); f(); }"#, &[r#"already lent for changing"#]);
}

#[test]
fn mut_is_needed() {
    check_err(r#"void fn main() { mut n := 1; f := void fn() => { n += 1; }; f(); }"#, &[r#"because `f` is not `mut`"#]);
    check_err(r#"void fn main() { n := 1; mut f := void fn() => { n += 1; }; f(); }"#, &[r#"because it is not `mut`"#]);
    check_err(r#"void fn main() { mut n := 1; mut f := void fn() => { n += 1; }; mt(f); on(f); }"#, &[r#"must be marked `mut`"#]);
    check_err(r#"void fn go<F>(F f) where F : void FnMut() { f(); } void fn main() { }"#, &[r#"`f` is a read-only parameter"#]);
    check_err(r#"struct S { i32 n; } impl S { void fn g(this) { mut f := void fn() => { this.n += 1; }; f(); } } void fn main() { }"#, &[r#"`this` is a read-only parameter"#]);
}

#[test]
fn kinds_of_closures() {
    check_err(r#"void fn main() { mut n := 1; rd(void fn() => { n += 1; }); }"#, &[r#"needs `Fn`, but this closure has only `FnMut`"#]);
    check_err(r#"void fn main() { d := own D { id = 1 }; mt(void fn() => { d.eat(); }); }"#, &[r#"needs `FnMut`, but this closure has only `FnOnce`"#]);
    check_err(r#"void fn main() { mut n := 1; mut f := void fn() => { n += 1; }; rd(f); }"#, &[r#"needs `Fn`, but this closure has only `FnMut`"#]);
    check_err(r#"void fn go<F>(own F f) where F : void FnOnce() { f(); f(); } void fn main() { }"#, &[r#"`f` was given away"#]);
}

#[test]
fn types_and_bounds() {
    check_err(r#"void fn main() { n := 1; pl(void fn() => { println("{0}", n); }); }"#, &[r#"this lambda uses `n` from outside, so it is not a plain function"#]);
    check_err(r#"void fn main() { rd(void fn(i32 x) => { }); }"#, &[r#"needs `void Fn()`"#]);
    check_err(r#"void fn main() { rd(5); }"#, &[r#"`i32` cannot be called"#]);
    check_err(r#"impl Fn<void fn()> for D { } void fn main() { }"#, &[r#"`Fn` cannot be implemented with `impl`"#]);
    check_err(r#"void fn main() { n := 1; f := void fn() => { println("{0}", n); }; println("{0}", f); }"#, &[r#"does not have the trait `Printable`"#]);
    check_err(r#"void fn go<F>(F f) { f(); } void fn main() { go(noop); }"#, &[r#"this is not a function"#]);
    check_err(r#"void fn go<F>(F f) where F : Fn { } void fn main() { }"#, &[r#"`Fn` needs the parameters and the result"#]);
    check_err(r#"struct S<F> { F f; } own S<void fn()> fn mk() { n := 1; return S { f = void fn() => { println("{0}", n); } }; } void fn main() { }"#, &[r#"mismatched types"#]);
    check_err(r#"void fn main() { x := 3; mut f := i32 fn() => x; f = i32 fn() => x + 1; }"#, &[r#"a type of its own"#]);
}

#[test]
fn borrows_do_not_escape() {
    check_err(r#"void fn main() { d := own D { id = 1 }; f := move D fn() => d; f().show(); }"#, &[r#"a closure cannot return a borrow of `d`"#]);
    check_err(r#"void fn main() { mut l := own List<i32>::new(); mut f := void fn() => { println("a"); }; { x := 5; f = void fn() => { println("{0}", x); }; } f(); }"#, &[r#"`x`, which no longer exists"#]);
    check_err(r#"void fn main() { mut s := "a"; { t := own String::from("x"); mut f := void fn() => { s = t; }; f(); } println("{0}", s); }"#, &[r#"a lambda cannot store something borrowed in `s`"#]);
    check_err(r#"void fn main() { mut r := ""; { a := own String::from("q"); f := string fn() => a; r = f(); } println("{0}", r); }"#, &[r#"`r` borrows `a`, which no longer exists"#]);
}

#[test]
fn move_is_not_reserved() {
    prints("void fn main() { move := 3; f := move void fn() => { println(\"a\"); }; f(); println(\"{0}\", move); }", "a\n3\n");
}

/// Generic code of another module with a closure in it, used with two types.
#[test]
fn closures_in_another_module() {
    let dir = std::env::temp_dir().join(format!("flint_closure_modules_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("util.fl"), r#"pub void fn each<T, F>(T[] xs, mut F f) where F : void FnMut(T) { foreach (x in xs) { f(x); } }
pub i32 fn count<T>(T[] xs, T y) where T : Equatable {
    mut n := 0;
    each(xs, void fn(T x) => { if (x == y) { n += 1; } });
    return n;
}
pub i32 fn small(i32 k) { f := i32 fn(i32 x) => x * k; return f(2); }
"#).unwrap();
    std::fs::write(dir.join("main.fl"), r#"use util;
void fn main() {
    println("{0} {1}", util::count([1, 2, 1], 1), util::count(["a", "b"], "b"));
    mut s := 0;
    util::each([1, 2], void fn(i32 x) => { s += x; });
    println("{0} {1}", s, util::small(4));
}
"#).unwrap();
    for args in [&["run", "--interp"][..], &["run"][..]] {
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).arg(dir.join("main.fl")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), "2 1\n3 8\n", "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
