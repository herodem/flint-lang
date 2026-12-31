//! `#[derive(...)]` for the traits of std (Equatable, Comparable, Hash, Default, Clone, Debug) and `{0:?}`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_derive_core_test_{}_{n}", std::process::id()));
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

/// All six on one struct, enums, generics, and what `{0:?}` writes.
#[test]
fn derives_and_debug_of_std_types() {
    let out = run(r##"use std::heap::{List, Box, String, HashMap, HashSet};
use std::heap::arc::Arc;
use std::hash::{Hash, DefaultHasher, Hasher};
use std::fmt::Debug;

#[derive(Debug, Equatable, Comparable, Hash, Clone, Default)]
struct Person { i32 id; String name; List<i32> marks; Option<(i32, bool)> extra; bool w; Box<char> c; }
#[derive(Debug)]
enum Shape { Circle(f64), Rect { f64 w, f64 h }, Nothing }
#[derive(Debug, Comparable, Hash, Equatable)]
struct Two<T> { T a; T[2] b; }

u64 fn hashOf<T>(T x) where T : Hash { mut s := own DefaultHasher::new(); x.hash(mut s); return s.finish(); }

void fn main() {
    println("{0:?} {1:?} {2:?} {3:?}", 5, -3, true, 'x');
    println("{0:?} {1:?} {2:?} {3:?} {4:?}", 2.0, 0.5, 1e20, -0.0, 1.0 / 3.0);
    println("{0:?} {1:?} {2:?}", "a\"b\\c\n\t\x1b\0ž'", '\'', '"');
    println("{0:?} {1:?} {2:?}", [1, 2], ("a", 2.0, 'c'), [[1.0], [2.5]]);
    Option<string> o = Some("x"); Option<i32> none = None;
    println("{0:?} {1:?}", o, none);
    println("{0:?} {1:?} {2:?}", 1..5, 1..<5, 2..);
    println("|{0,8:?}|{0,-8:?}|", "ab");
    p := own Person { id = 1, name = own String::from("Eva"), marks = own List<i32>::of([1, 2]), extra = Some((1, true)), w = false, c = own Box::new('a') };
    d := own Person::default();
    println("{0:?}", p);
    println("{0:?}", d);
    println("{0} {1} {2}", p.compare(d), d < p, p == p.copy());
    println("{0}", hashOf(p) == hashOf(p.copy()));
    println("{0:?} {1:?} {2:?}", Shape::Circle(1.0), Shape::Rect { w = 1.0, h = 2.5 }, Shape::Nothing);
    mut m := own HashMap<String, List<i32>>::new();
    m.insert(own String::from("k"), own List<i32>::of([1]));
    println("{0:?}", m);
    mut s := own HashSet<(i32, char)>::new();
    s.insert((1, 'a')); s.insert((1, 'a'));
    println("{0:?} {1}", s, s.len());
    t := own Two { a = "x", b = ["y", "z"] };
    println("{0:?} {1}", t, t.compare(t));
    println("{0}", (1, "b").compare((1, "a")));
    println("{0} {1}", [1, 2].compare([1, 3]), false.compare(true));
    println("{0} {1}", none.compare(Some(1)), own String::from("a") < own String::from("b"));
    a := own Arc::new(5);
    println("{0:?}", a);
    x := 5; r := &x;
    println("{0:?} {1}", *r, r);
    text := own string::format("{0:?}", o);
    println("{0:?}", text);
}
"##);
    assert_eq!(out, r##"5 -3 true 'x'
2.0 0.5 100000000000000000000.0 -0.0 0.3333333333333333
"a\"b\\c\n\t\u{1b}\0ž'" '\'' '"'
[1, 2] ("a", 2.0, 'c') [[1.0], [2.5]]
Some("x") None
1..5 1..<5 2..
|    "ab"|"ab"    |
Person { id = 1, name = "Eva", marks = [1, 2], extra = Some((1, true)), w = false, c = 'a' }
Person { id = 0, name = "", marks = [], extra = None, w = false, c = '\0' }
1 true true
true
Circle(1.0) Rect { w = 1.0, h = 2.5 } Nothing
{"k": [1]}
{(1, 'a')} 1
Two { a = "x", b = ["y", "z"] } 0
1
-1 -1
-1 true
5
5 5
"Some(\"x\")"
"##);
}

/// `&'a T` fields: what is behind the borrow counts.
#[test]
fn fields_with_borrows() {
    let out = run(r##"#[derive(Debug, Equatable, Comparable, Hash, Clone)]
struct View<'a> { string<'a> text; &'a i32 n; &'a i32[] part; }
#[derive(Debug, Comparable, Equatable)]
enum Ev<'a> { At(&'a i32), Other }
void fn main() {
    x := 5; a := [1, 2];
    v := own View { text = "ab", n = &x, part = a[..] };
    println("{0:?} {1}", v, v.compare(v));
    println("{0:?} {1}", Ev::At(&x), v == v);
}
"##);
    assert_eq!(out, r##"View { text = "ab", n = 5, part = [1, 2] } 0
At(5) true
"##);
}

/// A `Result` is only read, never cleaned up twice.
#[test]
fn debug_of_results() {
    let out = run(r##"use std::heap::{List,String};
use std::fmt::Debug;
struct S { i32 x; }
impl Drop for S { void fn drop(mut this) { println("drop {0}", this.x); } }
impl Debug for S { void fn debug(this, mut Writer out) { out.format("S{0}", this.x); } }
void fn main() {
    Result<S, String> r = own Ok(S { x = 3 });
    println("{0:?}", r);
    Result<S, String> q = own Err(own String::from("bad"));
    println("{0:?} {0:?}", q);
    Result<void, i32> w = Ok();
    println("{0:?}", w);
    Result<List<i32>, void> z = own Ok(own List<i32>::of([1]));
    println("{0:?}", z);
    a := own [S { x = 5 }];
    println("{0:?}", a);
}
"##);
    assert_eq!(out, r##"Ok(S3)
Err("bad") Err("bad")
Ok(())
Ok([1])
[S5]
drop 5
drop 3
"##);
}

/// `<` on tuples, arrays, slices, `bool`, `Option`, `List`, `String`.
#[test]
fn ordering_operators() {
    let out = run(r##"use std::heap::{List,String};
void fn main() {
    println("{0}", (1, "a") < (1, "b"));
    println("{0}", false < true);
    println("{0}", [1, 2] < [1, 3]);
    Option<i32> a = Some(1); Option<i32> b = None;
    println("{0}", b < a);
    l := own List<i32>::of([1, 2]); k := own List<i32>::of([2]);
    println("{0} {1}", l < k, l[..] < k[..]);
    s := own String::from("a");
    println("{0} {1} {2}", s < "b", "a" < s, s < s);
}
"##);
    assert_eq!(out, r##"true
true
true
true
true true
true false false
"##);
}

/// Errors, addresses, times, paths...
#[test]
fn debug_of_more_std_types() {
    let out = run(r##"use std::heap::{List,String};
use std::fmt::Debug;
use std::io; use std::net; use std::time; use std::env; use std::json; use std::xml; use std::path; use std::term; use std::panic;
use std::sync::mpsc;
use std::sync::Ordering;
use std::heapless;
use std::fmt;
use std::path::Path;
enum Day { Mo, Tu }
impl Debug for Day { void fn debug(this, mut Writer out) { out.write("D"); } }
void fn main() {
    println("{0:?}", io::Error::from(io::ErrorKind::NotFound));
    println("{0:?} {1:?}", io::ErrorKind::NotFound, own io::Error::other("bad"));
    println("{0:?} {1:?}", net::Ipv4Addr::new(1,2,3,4), net::Ipv4Addr::parse("x"));
    println("{0:?} {1:?}", time::Duration::fromMillis(1500), time::UNIX_EPOCH);
    println("{0:?} {1:?}", env::VarError::NotPresent, term::Key::Char(5));
    println("{0:?} {1:?}", term::Color::Red, Path::new("a/b"));
    println("{0:?}", json::parse("[1, {{\"a\": null}}]"));
    println("{0:?}", json::parse("[1"));
    println("{0:?} {1:?}", mpsc::RecvError { }, Ordering::AcqRel);
    println("{0:?}", fmt::Error { });
    println("{0:?}", "a".bytes());
}
"##);
    assert_eq!(out, r##"Error { kind = NotFound, message = "entity not found" }
NotFound Error { kind = Other, message = "bad" }
1.2.3.4 Err(AddrParseError("IPv4 address"))
1.5s SystemTime { secs = 0, nanos = 0 }
NotPresent Char(5)
Red "a/b"
Err(Error("key must be a string at line 1 column 6"))
Err(Error("EOF while parsing a list at line 1 column 3"))
RecvError AcqRel
Error
[97]
"##);
}

#[test]
fn heapless_types() {
    let out = run(r##"use std::heapless::{List, Set, String};
use std::fmt::Debug;
enum Day { Mo, Tu }
impl Debug for Day { void fn debug(this, mut Writer out) { out.write("D"); } }
void fn main() {
    mut l := own List<i32, 4>::new(); l.push(1); l.push(2);
    mut k := own List<i32, 4>::new(); k.push(1); k.push(3);
    println("{0:?} {1} {2}", l, l < k, l.compare(k));
    s := Set::of([Day::Mo]);
    println("{0:?}", s);
    mut t := own String<8>::new(); t.append("a\"b");
    println("{0:?} {1}", t, t.compare(t));
}
"##);
    assert_eq!(out, r##"[1, 2] true -1
{D}
"a\"b" 0
"##);
}

/// The generators need the heap only while compiling.
#[test]
fn without_the_heap() {
    let dir = project(&[("main.fl", r##"#[derive(Debug, Equatable, Comparable, Hash, Clone, Default)]
struct P { i32 x; bool y; }
void fn main() { println("{0:?} {1:?} {2:?}", P { x = 1, y = true }, "a", 2.0); println("{0:?}", P::default()); }
"##)]);
    let (ok, out, err) = flint(&dir, "run --interp --no-heap");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}");
    assert_eq!(out, "P { x = 1, y = true } \"a\" 2.0\nP { x = 0, y = false }\n");
}

#[test]
fn mistakes_in_default() {
    fails(
        r##"#[derive(Default)]
enum A { X, Y }
#[derive(Default)]
enum B { #[default] X, #[default] Y }
#[derive(Default)]
enum C { #[default] X(i32), Y }
struct N { i32 x; }
#[derive(Debug, Hash, Comparable, Equatable)]
struct D { i32 a; N n; }
void fn main() { println("{0:?}", 1); println("{0:?", 1); }
"##,
        &["`#[derive(Default)]` on an enum needs `#[default]` before one of its variants", "only one variant can have `#[default]`", "a variant with data cannot have `#[default]`"],
    );
}

#[test]
fn a_field_without_the_trait() {
    fails(
        r##"struct N { i32 x; }
#[derive(Debug, Hash, Comparable, Equatable)]
struct D { i32 a; N n; }
void fn main() { }
"##,
        &["`N` does not have the trait `Debug` (in the code of `#[derive(Debug)]`)", "`N` does not have the trait `Hash`", "`N` does not have the trait `Comparable`", "operator `==` cannot be used with `N`"],
    );
}

/// `{0}` needs `Printable`, `{0:?}` needs `Debug`; there is no derive for `Printable`.
#[test]
fn values_without_the_trait_of_the_placeholder() {
    fails(
        "struct P { i32 x; }\nvoid fn main() { p := own P { x = 1 }; println(\"{0}\", p); println(\"{0:?}\", p); println(\"{0:?x}\", 1); }",
        &["`P` does not have the trait `Printable`", "`P` does not have the trait `std::fmt::Debug`", "nothing can follow `?`"],
    );
    fails("#[derive(Printable)]\nstruct P { i32 x; }\nvoid fn main() { }", &["cannot find a generator for `Printable`"]);
}

/// A generic function is checked by its own bounds, not by who calls it.
#[test]
fn generic_functions_that_print() {
    fails(
        "void fn show<T>(T x) { println(\"{0}\", x); }\nvoid fn many<Args...>(Args... args) { foreach (a in args) { println(\"{0:?}\", a); } }\nvoid fn main() { show(3); many(3); }",
        &["`T` does not have the trait `Printable`", "main.fl:1:39", "`Args` does not have the trait `std::fmt::Debug`"],
    );
    let out = run(
        r##"use std::fmt::Debug;
void fn show<T>(T x) where T : Printable { println("{0}", x); }
void fn debug<T>(T x) where T : Debug { println("{0:?}", x); }
void fn many<Args...>(Args... args) where Args : Printable, Debug { foreach (a in args) { println("{0} {0:?}", a); } }
void fn log<Args...>(const string fmt, Args... args) { println(fmt, args...); }
void fn main() { show("a"); debug("a"); many(1, "b"); log("{0:?} {1}", "c", 'd'); }"##,
    );
    assert_eq!(out, "a\n\"a\"\n1 1\nb \"b\"\n\"c\" d\n");
}

/// A type inside itself.
#[test]
fn recursive_types() {
    let out = run(r##"use std::heap::{Box, List};
#[derive(Debug, Equatable, Comparable, Hash, Clone)]
enum Tree<T> { Leaf(T), Node { Box<Tree<T>> left, Box<Tree<T>> right }, Many(List<Tree<T>>) }
enum E { A(i32), B(Box<E>) }
void fn main() {
    Tree<i32> t = own Tree::Node { left = own Box::new(own Tree::Leaf(1)), right = own Box::new(own Tree::Leaf(2)) };
    println("{0:?} {1} {2}", t, t == t.copy(), t.compare(t));
    e := own E::B(own Box::new(own E::A(3)));
    println("{0} {1}", e, e == e);
}
"##);
    assert_eq!(out, r##"Node { left = Leaf(1), right = Leaf(2) } true 0
B(A(3)) true
"##);
}
