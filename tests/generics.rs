//! Tests of generics: generic functions and structs, number parameters,
//! traits, `impl Trait for`, `where` and the built-in traits.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_generics_test_{}_{n}.fl", std::process::id()));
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


fn run_ok(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}


fn run_err(src: &str, expected: &str) {
    let (ok, _, err) = flint("run", src);
    assert!(!ok, "program succeeded, expected a runtime error");
    assert!(err.contains(expected), "expected `{expected}` in:\n{err}");
}

const POINT: &str = r#"
copy struct Point { i32 x; i32 y; }
impl Comparable for Point {
    i32 fn compare(this, Point other) { return (this.x + this.y) - (other.x + other.y); }
}
impl Equatable for Point {
    bool fn equals(this, Point other) { return this.x == other.x && this.y == other.y; }
}
impl Printable for Point {
    void fn write(this, mut Writer out) { out.format("({0}, {1})", this.x, this.y); }
}
"#;

#[test]
fn generic_function_infers_types() {
    let out = run_ok(r#"
own T fn max<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }
void fn main() {
    println("{0}", max(3, 7));
    println("{0}", max("pear", "apple"));
    println("{0}", max(2.5, 1.5));
    u8 x = 200;
    println("{0}", max(x, 100));
}
"#);
    assert_eq!(out, "7\npear\n2.5\n200\n");
}

#[test]
fn explicit_type_arguments() {
    let out = run_ok(r#"
own T fn max<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }
T[N] fn fill<T, i32 N>(T v) where T : Copy { return [v; N]; }
void fn main() {
    println("{0}", max<f64>(1.5, 0.5));
    println("{0}", fill<u8, 3>(7));
    i32[4] a = fill(1);
    println("{0}", a);
}
"#);
    assert_eq!(out, "1.5\n[7, 7, 7]\n[1, 1, 1, 1]\n");
}

#[test]
fn comparison_operators_need_comparable() {
    check_err(
        "own T fn max<T>(own T a, own T b) { return a > b ? a : b; }\nvoid fn main() { }",
        &["operator `>` cannot be used with `T`", "add `where T : Comparable`"],
    );
}

#[test]
fn errors_are_found_at_the_definition() {
    // The body is checked even when the function is never called.
    check_err(
        "void fn show<T>(T x) { println(\"{0}\", x); }\nvoid fn main() { }",
        &["`T` does not have the trait `Printable`", "where T : Printable"],
    );
    check_err(
        "void fn f<T>(T x) { x.go(); }\nvoid fn main() { }",
        &["`T` has no method `go`"],
    );
    check_err(
        "void fn f<T>(T a, T b) { x := a + b; }\nvoid fn main() { }",
        &["operator `+` cannot be used with `T`"],
    );
}

#[test]
fn struct_traits_enable_operators_and_print() {
    let src = format!("{POINT}{}", r#"
own T fn max<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }
void fn main() {
    p := Point { x = 1, y = 2 };
    q := Point { x = 5, y = 0 };
    println("{0}", max(p, q));
    println("{0}", p == q);
    println("{0}", p != q);
    println("{0}", p < q);
    println("{0}", p);
    println("{0}", string::format("{0}!", q));
    Point[2] ps = [p, q];
    println("{0}", ps);
}
"#);
    assert_eq!(run_ok(&src), "(5, 0)\nfalse\ntrue\ntrue\n(1, 2)\n(5, 0)!\n[(1, 2), (5, 0)]\n");
}

#[test]
fn missing_trait_is_reported_at_the_call() {
    check_err(
        r#"
struct Point { i32 x; }
own T fn max<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }
void fn main() { a := own Point { x = 1 }; b := own Point { x = 2 }; m := max(a, b); }
"#,
        &["`Point` does not have the trait `Comparable`, which `T` of `max` needs", "impl Comparable for Point"],
    );
    check_err(
        "struct P { i32 x; }\nvoid fn main() { p := own P { x = 1 }; println(\"{0}\", p == p); }",
        &["operator `==` cannot be used with `P`", "impl Equatable for P"],
    );
}

#[test]
fn where_with_several_traits() {
    let out = run_ok(r#"
void fn report<K, V>(K key, V value)
    where K : Printable, Equatable
    where V : Printable
{
    println("{0}", string::format("{0} = {1}", key, value));
    println("{0}", key == key);
}
void fn main() { report("speed", 42); }
"#);
    assert_eq!(out, "speed = 42\ntrue\n");
}

#[test]
fn user_traits() {
    let out = run_ok(r#"
trait Shape {
    f64 fn area(this);
    string fn name(this);
}
trait Counter { void fn inc(mut this); }
struct Circle { f64 r; }
impl Shape for Circle {
    f64 fn area(this) { return 3.0 * this.r * this.r; }
    string fn name(this) { return "circle"; }
}
struct C { i32 n; }
impl Counter for C { void fn inc(mut this) { this.n++; } }
void fn describe<S>(S s) where S : Shape { println("{0}", string::format("{0}: {1}", s.name(), s.area())); }
void fn twice<T>(mut T c) where T : Counter { c.inc(); c.inc(); }
void fn main() {
    describe(Circle { r = 2.0 });
    mut c := own C { n = 0 };
    twice(mut c);
    println("{0}", c.n);
}
"#);
    assert_eq!(out, "circle: 12\n2\n");
}

#[test]
fn trait_impl_must_match() {
    check_err(
        r#"
trait Shape { f64 fn area(this); }
struct P { i32 x; }
impl Shape for P { i32 fn area(this) { return 1; } }
struct Q { i32 x; }
impl Shape for Q { }
struct R { i32 x; }
impl Shape for R { f64 fn area(this) { return 1.0; } void fn extra(this) { } }
void fn main() { }
"#,
        &[
            "method `area` does not match trait `Shape`",
            "`impl Shape for Q` is missing the method `area`",
            "`extra` is not a method of trait `Shape`",
        ],
    );
    check_err(
        "struct P { i32 x; }\nimpl Copy for P { }\nvoid fn main() { }",
        &["`Copy` cannot be implemented with `impl`", "copy struct P"],
    );
    check_err(
        "struct P { i32 x; }\nimpl Nope for P { }\nvoid fn main() { }",
        &["cannot find trait `Nope`"],
    );
}

#[test]
fn generic_struct_and_methods() {
    let out = run_ok(r#"
struct Pair<A, B> { A first; B second; }
impl<A, B> Pair<A, B> where A : Clone where B : Clone {
    A fn getFirst(this) { return this.first; }
    void fn setSecond(mut this, own B v) { this.second = own v; }
    own Pair<B, A> fn swap(this) { return Pair<B, A> { first = own this.second.copy(), second = own this.first.copy() }; }
}
void fn main() {
    mut p := own Pair { first = own String::from("jan"), second = 3 };
    println("{0}", p.getFirst());
    p.setSecond(9);
    q := own p.swap();
    println("{0}", q.first);
    println("{0}", q.second);
    Pair<i32, bool> r = own Pair { first = 1, second = true };
    println("{0}", r.second);
    n := own Pair<Pair<i32, i32>, string> { first = Pair { first = 1, second = 2 }, second = "x" };
    println("{0}", n.first.second);
}
"#);
    assert_eq!(out, "jan\n9\njan\ntrue\n2\n");
}

#[test]
fn generic_struct_errors() {
    check_err(
        "struct Pair<A, B> { A first; B second; }\nvoid fn main() { Pair p = own Pair { first = 1, second = 2 }; }",
        &["`Pair` needs its type arguments"],
    );
    check_err(
        "struct S<T> where T : Copy { T v; }\nvoid fn main() { S<String> s = own S { v = own String::from(\"a\") }; }",
        &["`String` does not have the trait `Copy`, which `T` of `S` needs"],
    );
    check_err(
        "struct W<T> { T v; }\nimpl W { }\nvoid fn main() { }",
        &["an `impl` of the generic struct `W` must declare its parameters", "impl<T> W<T>"],
    );
    check_err(
        "copy struct W<T> { T v; }\nvoid fn main() { }",
        &["field `v` has type `T`, which is not copy", "where T : Copy"],
    );
}

#[test]
fn conditional_trait_impl() {
    let out = run_ok(r#"
struct Box<T> { T v; }
impl<T> Printable for Box<T> where T : Printable {
    void fn write(this, mut Writer out) { out.format("Box({0})", this.v); }
}
impl<T> Equatable for Box<T> where T : Equatable {
    bool fn equals(this, Box<T> other) { return this.v == other.v; }
}
void fn main() {
    println("{0}", Box { v = 5 });
    println("{0}", Box { v = "a" } == Box { v = "a" });
}
"#);
    assert_eq!(out, "Box(5)\ntrue\n");
    check_err(
        r#"
struct P { i32 x; }
struct Box<T> { T v; }
impl<T> Printable for Box<T> where T : Printable {
    void fn write(this, mut Writer out) { out.format("Box({0})", this.v); }
}
void fn main() { println("{0}", Box { v = P { x = 1 } }); }
"#,
        &["`Box<P>` does not have the trait `Printable`"],
    );
}

#[test]
fn number_parameters() {
    let out = run_ok(r#"
struct Stack<T, usize N> where T : Copy { T[N] items; usize count; }
impl<T, usize N> Stack<T, N> where T : Copy {
    own Stack<T, N> fn filled(T zero) { return Stack<T, N> { items = [zero; N], count = 0 }; }
    usize fn capacity(this) { return N; }
    void fn push(mut this, T v) { this.items[this.count] = v; this.count++; }
    T fn top(this) { return this.items[this.count - 1]; }
}
i32 fn sum<usize N>(i32[N] a) {
    mut s := 0;
    for (mut i := 0; i < N; i++) { s += a[i]; }
    return s;
}
i32 fn total<usize N>(i32[N] a) { return sum(a) * 100 + (i32)N; }
void fn main() {
    mut s := own Stack<u8, 3>::filled(0);
    s.push(5);
    s.push(6);
    println("{0}", s.top());
    println("{0}", s.capacity());
    println("{0}", total([1, 2, 3, 4]));
}
"#);
    assert_eq!(out, "6\n3\n1004\n");
    // The capacity is fixed: a fourth push is out of bounds.
    run_err(r#"
struct Stack<T, usize N> where T : Copy { T[N] items; usize count; }
impl<T, usize N> Stack<T, N> where T : Copy {
    void fn push(mut this, T v) { this.items[this.count] = v; this.count++; }
}
void fn main() {
    mut s := own Stack<i32, 3> { items = [0; 3], count = 0 };
    s.push(1); s.push(2); s.push(3); s.push(4);
}
"#, "out of bounds");
}

#[test]
fn number_parameter_errors() {
    check_err(
        "i32 fn f<i32 N>() { g := i32 fn(i32 a) => a + N; return 0; }\nvoid fn main() { }",
        &["a lambda cannot use the number parameter `N`"],
    );
    check_err(
        "struct S<T, i32 N> { T[N] a; }\nvoid fn main() { S<i32, -1> s = S { a = [] }; }",
        &[],
    );
}

#[test]
fn inference_errors() {
    check_err(
        "void fn none<T>() { }\nvoid fn main() { none(); }",
        &["cannot tell what `T` is in this call of `none`", "none<T>(...)"],
    );
    check_err(
        "T fn id<T>(T a) { return a; }\nvoid fn main() { x := id<i32, i32>(1); }",
        &["`id` takes 1 type argument(s), but 2 were given"],
    );
    check_err(
        "T fn id<T>(T a) { return a; }\nvoid fn main() { f := id; }",
        &["`id` is a generic function, so it can only be called"],
    );
}

#[test]
fn ownership_rules_apply_to_type_parameters() {
    // `T` may be a move type, so a plain `T` parameter is only borrowed.
    check_err(
        "own T fn keep<T>(T a) { return a; }\nvoid fn main() { }",
        &["`a` is only borrowed, so it cannot be given away"],
    );
    // `own T` moves the argument.
    check_err(
        "void fn take<T>(own T x) { }\nvoid fn main() { s := own String::from(\"hi\"); take(own s); println(\"{0}\", s); }",
        &["`s` was given away"],
    );
    // A borrowed result keeps its source alive.
    check_err(
        r#"
struct P { i32 x; }
T fn first<T>(T a, T b) { return a; }
void fn take(own P p) { }
void fn main() { a := own P { x = 1 }; b := own P { x = 2 }; f := first(a, b); take(own a); println("{0}", f.x); }
"#,
        &["cannot give away `a` because it is borrowed"],
    );
    // With `Copy` values are copied freely.
    let out = run_ok(r#"
T fn twice<T>(T a) where T : Copy { b := a; c := a; return c; }
void fn main() { println("{0}", twice(4)); }
"#);
    assert_eq!(out, "4\n");
}

#[test]
fn borrowed_result_is_a_copy_for_copy_types() {
    let out = run_ok(r#"
struct Pair<A, B> { A first; B second; }
impl<A, B> Pair<A, B> { A fn getFirst(this) { return this.first; } }
void fn main() {
    mut p := own Pair { first = 1, second = "a" };
    mut x := p.getFirst();
    p.first = 10;
    x++;
    println("{0}", x);
    println("{0}", p.first);
}
"#);
    assert_eq!(out, "2\n10\n");
}

#[test]
fn builtin_trait_methods() {
    let out = run_ok(r#"
bool fn less<T>(T a, T b) where T : Comparable { return a.compare(b) < 0; }
own String fn text<T>(T x) where T : Printable { return x.toString(); }
void fn main() {
    println("{0}", 3.compare(5));
    println("{0}", "b".compare("a"));
    println("{0}", "x".equals("x"));
    println("{0}", less(2.5, 3.5));
    println("{0}", text(true));
}
"#);
    assert_eq!(out, "-1\n1\ntrue\ntrue\ntrue\n");
}

#[test]
fn recursion_and_nested_generic_calls() {
    let out = run_ok(r#"
own T fn max<T>(own T a, own T b) where T : Comparable { return a > b ? a : b; }
T fn max3<T>(T a, T b, T c) where T : Comparable, Copy { return max(max(a, b), c); }
i32 fn depth<T>(T x, i32 n) where T : Printable { if (n == 0) { println("{0}", x); return 0; } return 1 + depth(x, n - 1); }
void fn main() {
    println("{0}", max3(1, 9, 4));
    println("{0}", depth("hi", 3));
}
"#);
    assert_eq!(out, "9\nhi\n3\n");
}

#[test]
fn where_errors() {
    check_err(
        "void fn f<T>(T x) where U : Copy { }\nvoid fn main() { }",
        &["`U` is not a type parameter of this function"],
    );
    check_err(
        "void fn f<T>(T x) where T : Nope { }\nvoid fn main() { }",
        &["cannot find trait `Nope`"],
    );
    check_err(
        "void fn f(i32 x) where T : Copy { }\nvoid fn main() { }",
        &["has no type parameters, so it cannot have `where`"],
    );
    check_err(
        "struct P { i32 x; }\nvoid fn f(Comparable x) { }\nvoid fn main() { }",
        &["`Comparable` is a trait, not a type"],
    );
}

#[test]
fn generics_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/generics.fl")).unwrap();
    let out = run_ok(&src);
    assert!(out.starts_with("7\npear\n1.5\n(5, 0)\nfalse\ntrue\n"), "{out}");
    assert!(out.contains("top 20, capacity 4"), "{out}");
}

/// The type parameters of std have nothing in common with the items of the
/// program that happen to have the same name.
#[test]
fn program_items_named_like_type_parameters() {
    let body = r#"use std::heap::{Box, List, HashMap, HashSet};
use std::mem;
use std::hash::{Hash, Hasher};
@DECL@
struct Pt { i32 x; }
impl Printable for Pt { void fn write(this, mut Writer out) { out.format("P{0}", this.x); } }
impl Hash for Pt { void fn hash<HH>(this, mut HH state) where HH : Hasher { this.x.hash(mut state); } }
impl Equatable for Pt { bool fn equals(this, Pt other) { return this.x == other.x; } }
void fn main() {
    mut l := own List<i32>::new();
    l.push(3); l.push(1);
    mut m := own HashMap<Pt, List<i32>>::new();
    m.entry(own Pt { x = 1 }).orInsert(own List<i32>::new()).push(5);
    m.insert(own Pt { x = 2 }, own l.copy());
    b := own Box::new(own Pt { x = 9 });
    mut a := 1; mut c := 2;
    mem::swap(mut a, mut c);
    Option<i32> o = Some(4);
    mut s := own HashSet<i32>::new();
    s.insert(4);
    println("{0} {1} {2} {3} {4} {5} {6}", l, m.len(), b, a, o.or(1), l.contains(3), s.len());
    foreach (kv in m) { }
    @USE@
}
"#;
    for (decl, usage) in [
        ("struct T { i32 x; }", "q := own T { x = 8 }; println(\"{0}\", q.x);"),
        ("enum Q { A, B }", "q := Q::A; println(\"8\");"),
        ("const i32 N = 8;", "println(\"{0}\", N);"),
        ("i32 fn K() { return 8; }", "println(\"{0}\", K());"),
    ] {
        let out = run_ok(&body.replace("@DECL@", decl).replace("@USE@", usage));
        assert!(out.ends_with("8\n"), "{decl}: {out}");
    }
    // A function or a global is no type: a type parameter of the program may have its name.
    let out = run_ok(
        r#"use std::heap::List;
use std::hash::{Hash, Hasher};
const i32 T = 8;
i32 fn H() { return 1; }
struct Two<T> { T a; T b; }
impl<T> Two<T> where T : Clone { own T fn first(this) { return this.a.copy(); } }
own T fn mk<T>() where T : Default { return T::default(); }
struct Pt { i32 x; }
impl Hash for Pt { void fn hash<H>(this, mut H state) where H : Hasher { this.x.hash(mut state); } }
own List<T> fn one<T>(own T v) { mut l := own List<T>::new(); l.push(own v); return l; }
void fn main() {
    i32 z = mk();
    p := own Two { a = 1, b = 2 };
    println("{0} {1} {2} {3}", z, p.first(), one(5), H());
    println("{0}", T);
}
"#,
    );
    assert_eq!(out, "0 1 [5] 1\n8\n");
}
