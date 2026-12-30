//! Generic traits: `trait Convert<T>`, `impl Convert<f64> for X`, `where X : Convert<f64>`.


const TAG: &str = "gtraits";

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn strip(b: &[u8]) -> String {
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
}

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a one-file program: (success, stdout, stderr).
fn run_mode(src: &str, interp: bool) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_{}_test_{}_{n}", TAG, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.arg("run");
    if interp {
        cmd.arg("--interp");
    }
    let out = cmd.arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (with clang) natively: both must
/// succeed with the same output; gives the output.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run_mode(src, true);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(src, false);
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
        assert!(nok, "native run failed:\n{nerr}");
        assert_eq!(out, nout, "native output differs");
    }
    out
}

/// A program that runs into a runtime error (in both): the interpreter's stderr.
#[allow(dead_code)]
fn run_fails(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected a runtime error");
    if have_clang() {
        let (nok, _, nerr) = run_mode(src, false);
        assert!(!nok, "expected a native runtime error");
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
    }
    err
}

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}


#[test]
fn generic_trait_with_impls_and_bounds() {
    let out = run_ok(r#"
trait Convert<T> {
    T fn convert(this);
    T fn again(this) { return this.convert(); }
}
copy struct Celsius { f64 deg; }
impl Convert<f64> for Celsius { f64 fn convert(this) { return this.deg * 1.8 + 32.0; } }
struct Wrap<T> { T inner; }
impl<T> Convert<T> for Wrap<T> where T : Copy { T fn convert(this) { return this.inner; } }
f64 fn twice<X>(X x) where X : Convert<f64> { return x.convert() * 2.0; }
R fn conv<X, R>(X x) where X : Convert<R> where R : Copy { return x.convert(); }
void fn main() {
    c := Celsius { deg = 100.0 };
    println("{0}", c.convert());
    println("{0}", twice(c));
    println("{0}", c.again());
    w := own Wrap<f64> { inner = 2.5 };
    println("{0}", twice(w));
    println("{0}", conv<Celsius, f64>(Celsius { deg = 0.0 }));
    n := own Wrap<i32> { inner = 7 };
    println("{0}", n.again());
}
"#);
    assert_eq!(out, "212\n424\n212\n5\n32\n7\n");
}

#[test]
fn generic_trait_errors() {
    let err = check_err(r#"
trait Convert<T> { T fn convert(this); }
struct Wrap<T> { T inner; }
impl<T> Convert<T> for Wrap<T> where T : Copy { T fn convert(this) { return this.inner; } }
copy struct Bad { i32 x; }
impl Convert for Bad { i32 fn convert(this) { return 1; } }
f64 fn twice<X>(X x) where X : Convert<f64> { return x.convert() * 2.0; }
f64 fn three<X>(X x) where X : Convert { return 1.0; }
f64 fn four<X>(X x) where X : Printable<i32> { return 1.0; }
void fn main() {
    w := own Wrap<i32> { inner = 2 };
    println("{0}", twice(w));
}
"#);
    assert!(err.contains("trait `Convert` needs 1 type argument(s): `Convert<T>`"), "{err}");
    assert!(err.contains("`Wrap<i32>` has `Convert<i32>`, but `X` of `twice` needs `Convert<f64>`"), "{err}");
    assert!(err.contains("trait `Printable` takes no type arguments"), "{err}");
}

#[test]
fn trait_methods_without_this() {
    let out = run_ok(r#"
trait Make {
    own Self fn make();
    i32 fn size();
}
copy struct P { i32 x; }
impl Make for P { P fn make() { return P { x = 5 }; } i32 fn size() { return 1; } }
enum Color { Red, Green }
impl Make for Color { Color fn make() { return Color::Green; } i32 fn size() { return 2; } }
own T fn build<T>() where T : Make { return T::make(); }
i32 fn sizeOf<T>() where T : Make { return T::size(); }
void fn main() {
    println("{0}", P::make().x);
    q := build<P>();
    println("{0}", q.x);
    println("{0}", build<Color>());
    println("{0}", sizeOf<P>() + sizeOf<Color>());
}
"#);
    assert_eq!(out, "5\n5\nGreen\n3\n");
}

#[test]
fn associated_types() {
    let out = run_ok(r#"
trait Plus<T> {
    type Output;
    own Output fn plus(this, T other);
    own Output fn twice(this, T other) { return this.plus(other); }
}
copy struct V { i32 x; }
impl Plus<V> for V {
    type Output = V;
    V fn plus(this, V o) { return V { x = this.x + o.x }; }
}
copy struct W<T> where T : Copy { T v; }
impl<T> Plus<T> for W<T> where T : Copy {
    type Output = (T, T);
    (T, T) fn plus(this, T o) { return (this.v, o); }
}
own T::Output fn sum<T>(T a, T b) where T : Plus<T> { return a.plus(b); }
void fn main() {
    a := V { x = 1 };
    println("{0}", sum(a, a).x);
    println("{0}", a.twice(a).x);
    w := W<f64> { v = 1.5 };
    t := w.plus(2.5);
    println("{0}", t.1);
}
"#);
    assert_eq!(out, "2\n2\n2.5\n");
}

#[test]
fn associated_type_errors() {
    let err = check_err(r#"
trait Plus<T> { type Output; own Output fn plus(this, T other); }
trait Minus<T> { type Output; own Output fn minus(this, T other); }
copy struct V { i32 x; }
impl Plus<V> for V { V fn plus(this, V o) { return o; } }
copy struct U { i32 x; }
impl Plus<U> for U { type Output = U; type Extra = i32; U fn plus(this, U o) { return o; } }
own T::Nope fn a<T>(T x) where T : Plus<T> { return x.plus(x); }
own T::Output fn b<T>(T x) where T : Plus<T> where T : Minus<T> { return x.plus(x); }
void fn main() { }
"#);
    assert!(err.contains("`impl Plus for V` is missing `type Output = ...;`"), "{err}");
    assert!(err.contains("trait `Plus` has no associated type `Extra`"), "{err}");
    assert!(err.contains("`T` has no associated type `Nope`"), "{err}");
    assert!(err.contains("`T::Output` is unclear: `Output` is in Plus and Minus"), "{err}");
}

#[test]
fn supertraits_and_lenient_impls() {
    let out = run_ok(r#"
trait Named { type Label; Label fn label(this); }
trait Loud : Named {
    Label fn shout(this) { return this.label(); }
    void fn hi(this);
}
trait Bump { void fn bump(mut this); }
copy struct P { i32 n; }
impl Named for P { type Label = i32; i32 fn label(this) { return this.n; } }
impl Loud for P { void fn hi(this) { println("hi"); } }
impl Bump for P { void fn bump(this) { println("bump"); } }
void fn both<T>(T x) where T : Loud where T::Label : Printable { x.hi(); println("{0}", x.label()); }
void fn twice<T>(mut T x) where T : Bump { x.bump(); x.bump(); }
void fn main() {
    p := P { n = 7 };
    println("{0}", p.shout());
    both(p);
    p.bump();
    mut q := P { n = 1 };
    twice(mut q);
}
"#);
    assert_eq!(out, "7\nhi\n7\nbump\nbump\nbump\n");
    let err = check_err(r#"
trait Named { i32 fn label(this); }
trait Loud : Named { void fn hi(this); }
trait A : B { }
trait B : A { }
copy struct Q { i32 n; }
impl Loud for Q { void fn hi(this) { } }
void fn main() { }
"#);
    assert!(err.contains("`Q` needs `Named` too, because `trait Loud : Named`"), "{err}");
    assert!(err.contains("cannot need itself"), "{err}");
}

#[test]
fn generic_code_uses_the_traits_receiver() {
    // The impl takes `this`, but generic code knows only the trait's `mut this`.
    let src = "trait Bump { void fn bump(mut this); }\nstruct A { i32 n; }\nimpl Bump for A { void fn bump(this) { } }\nvoid fn twice<T>(T x) where T : Bump { x.bump(); }\nvoid fn main() { a := own A { n = 1 }; a.bump(); twice(a); }\n";
    let dir = std::env::temp_dir().join(format!("flint_gt_recv_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_flint")).args(["check", file.to_str().unwrap()]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("cannot call `bump` on `x`"), "{err}");
    assert_eq!(err.matches("Error").count(), 1, "{err}");
}

#[test]
fn several_impls_of_one_generic_trait() {
    let out = run_ok(r#"
trait Scale<T> { type Output; own Output fn scale(this, T by); }
copy struct V { f64 x; f64 y; }
impl Scale<f64> for V { type Output = V; V fn scale(this, f64 by) { return V { x = this.x * by, y = this.y * by }; } }
impl Scale<V> for V { type Output = f64; f64 fn scale(this, V by) { return this.x * by.x + this.y * by.y; } }
trait Name<T> { string fn name(this); }
impl Name<i32> for V { string fn name(this) { return "i32"; } }
impl Name<f64> for V { string fn name(this) { return "f64"; } }
own T::Output fn twice<T>(T v) where T : Scale<f64> { return v.scale(2.0); }
string fn nm<T>(T v) where T : Name<f64> { return v.name(); }
void fn main() {
    v := V { x = 1.0, y = 2.0 };
    println("{0}", v.scale(3.0).y);
    println("{0}", v.scale(v));
    println("{0}", twice(v).x);
    println("{0}", nm(v));
}
"#);
    assert_eq!(out, "6\n5\n2\nf64\n");
    let err = check_err(r#"
trait Name<T> { string fn name(this); }
struct V { i32 x; }
impl Name<i32> for V { string fn name(this) { return "i32"; } }
impl Name<f64> for V { string fn name(this) { return "f64"; } }
impl Name<i32> for V { string fn name(this) { return "again"; } }
void fn main() { v := own V { x = 1 }; println("{0}", v.name()); }
"#);
    assert!(err.contains("already has `impl Name<i32>`"), "{err}");
    assert!(err.contains("has `name` from several impls"), "{err}");
}

#[test]
fn associated_type_of_a_supertrait_in_a_field() {
    let out = run_ok(r#"trait Base { type Error; }
trait Wr : Base {
    own Result<i32, Error> fn put(mut this, i32 x);
    own Result<i32, Error> fn twice(mut this, i32 x) {
        mut out := own Ad<Self> { inner = &mut this, error = None };
        out.go(x);
        match (own out.error) { Some(e) => { return Err(own e); } None => { return Ok(x); } }
    }
}
struct Ad<'a, W> where W : Wr { &'a mut W inner; Option<W::Error> error; }
trait Go { void fn go(mut this, i32 x); }
impl<W> Go for Ad<W> where W : Wr {
    void fn go(mut this, i32 x) { match (this.inner.put(x)) { Ok(v) => { } Err(e) => { this.error = own Some(own e); } } }
}
struct S { i32 n; }
impl Base for S { type Error = i32; }
impl Wr for S { Result<i32, i32> fn put(mut this, i32 x) { this.n += x; if (x > 3) { return Err(x * 2); } return Ok(x); } }
void fn main() {
    mut s := own S { n = 0 };
    println("{0} {1} {2}", s.twice(2).unwrap(), s.twice(5).isErr(), s.n);
}
"#);
    assert_eq!(out, "2 true 7\n");
    let out = run_ok(r#"trait Base { type Error; }
struct S { i32 n; }
impl Base for S { type Error = i64; }
enum Why<W> where W : Base { Bad(W::Error), Fine }
void fn main() {
    Why<S> w = own Why::Bad(7);
    match (w) { Why::Bad(e) => { println("{0}", e); } Why::Fine => { println("fine"); } }
}
"#);
    assert_eq!(out, "7\n");
}
