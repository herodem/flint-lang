//! Tests of the types without the heap (`std::heapless`: `List<T, N>`,
//! `Set<E>`) and of the language features they use: `Sliceable`, `Iterable`,
//! `Enum`, `[undefined; N]`, `panic`, `unwrap` / `expect`, `Ok()`.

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

/// Runs a one-file program (its folder has no `std`, so the std next to the
/// compiler is used): (success, stdout, stderr).
fn run(src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_heapless_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn run_ok(src: &str) -> String {
    let (ok, out, err) = run(src);
    assert!(ok, "expected success, got:\n{err}");
    out
}

fn run_err(src: &str) -> String {
    let (ok, _, err) = run(src);
    assert!(!ok, "expected an error");
    err
}

// ----- List ------------------------------------------------------------------

#[test]
fn list_push_pop_and_capacity() {
    let out = run_ok(r#"
use std::heapless::List;
void fn main() {
    mut List<i32, 3> list = own List::new();
    println("{0}", list.isEmpty());
    list.push(1);
    list.push(2);
    list.push(3);
    println("{0}", list.isFull());
    match (list.tryPush(4)) {
        Ok(_) => { println("added"); }
        Err(v) => { println("{0}", "full, got back " + v.toString()); }
    }
    println("{0}", list);
    println("{0}", list.len());
    println("{0}", list.capacity());
    println("{0}", list.pop());
    println("{0}", list.pop());
    println("{0}", list.pop());
    println("{0}", list.pop());
}
"#);
    assert_eq!(out, "true\ntrue\nfull, got back 4\n[1, 2, 3]\n3\n3\nSome(3)\nSome(2)\nSome(1)\nNone\n");
}

#[test]
fn list_used_like_an_array() {
    let out = run_ok(r#"
use std::heapless::List;
i32 fn sum(i32[] s) { mut t := 0; foreach (x in s) { t += x; } return t; }
void fn twice(mut i32[] s) { foreach (mut x in s) { x *= 2; } }
void fn main() {
    mut l := own List<i32, 8>::of([1, 2, 3, 4]);
    println("{0}", l[0] + l[$]);
    l[1] = 20;
    l[2] += 5;
    l[0]++;
    println("{0}", l);
    println("{0}", sum(l));
    twice(mut l);
    println("{0}", l);
    println("{0}", l[1..2]);
    part := l[1..$];
    println("{0}", part.len);
    foreach (mut x in l) { x = 0; }
    foreach (x in l) { println("{0}", x); }
}
"#);
    assert_eq!(out, "5\n[2, 20, 8, 4]\n34\n[4, 40, 16, 8]\n[40, 16]\n3\n0\n0\n0\n0\n");
}

#[test]
fn list_index_is_checked_against_the_length() {
    let err = run_err("use std::heapless::List;\nvoid fn main() { l := own List<i32, 8>::of([1, 2]); println(\"{0}\", l[2]); }\n");
    assert!(err.contains("index 2 is out of bounds"), "{err}");
}

#[test]
fn list_insert_remove_clear() {
    let out = run_ok(r#"
use std::heapless::List;
void fn main() {
    mut l := own List<string, 5>::of(["b", "d"]);
    l.insert(0, "a");
    l.insert(2, "c");
    l.insert(4, "e");
    println("{0}", l);
    println("{0}", l.tryInsert(1, "x").isErr());
    println("{0}", l.remove(1));
    println("{0}", l);
    println("{0}", l.contains("c"));
    println("{0}", l.indexOf("e"));
    println("{0}", l.indexOf("z"));
    l.clear();
    println("{0}", l.len());
    l.push("again");
    println("{0}", l);
}
"#);
    assert_eq!(out, "[a, b, c, d, e]\ntrue\nb\n[a, c, d, e]\ntrue\nSome(3)\nNone\n0\n[again]\n");
}

#[test]
fn list_of_structs() {
    let out = run_ok(r#"
use std::heapless::List;
struct Player { string name; i32 score; }
void fn main() {
    mut team := own List<Player, 4>::new();
    team.push(own Player { name = "Jan", score = 1 });
    team.push(own Player { name = "Eva", score = 2 });
    team[0].score += 10;
    foreach (mut p in team) { p.score++; }
    foreach (p in team) { println("{0}", p.name + " " + p.score.toString()); }
    first := own team.remove(0);
    println("{0}", first.name);
    println("{0}", team.len());
    println("{0}", team[0].name);
}
"#);
    assert_eq!(out, "Jan 12\nEva 3\nJan\n1\nEva\n");
}

#[test]
fn list_equality_and_copy() {
    let out = run_ok(r#"
use std::heapless::List;
void fn main() {
    a := own List<i32, 4>::of([1, 2]);
    mut b := own a.copy();
    println("{0}", a == b);
    b.push(3);
    println("{0}", a == b);
    println("{0}", a);
}
"#);
    assert_eq!(out, "true\nfalse\n[1, 2]\n");
}

#[test]
fn list_errors() {
    let err = run_err("use std::heapless::List;\nvoid fn main() { l := own List<i32, 4>::of([1]); l[0] = 5; }\n");
    assert!(err.contains("cannot change `l[0]` because `l` is not `mut`"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { l := own List<i32, 2>::of([1, 2, 3]); }\n");
    assert!(err.contains("panic: List::of: 3 values do not fit into a list of capacity 2"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { mut l := own List<i32, 2>::new(); l.remove(0); }\n");
    assert!(err.contains("List::remove: index 0 is out of bounds (length 0)"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { mut l := own List<i32, 1>::new(); l.tryPush(1); }\n");
    assert!(err.contains("the error is not handled"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { mut l := own List<i32, 1>::new(); l.push(1); l.push(2); }\n");
    assert!(err.contains("panic: List::push: the list is full (capacity 1)"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { mut l := own List<i32, 1>::new(); l.push(1); l.tryPush(2).expect(\"no room\"); }\n");
    assert!(err.contains("panic: no room (the result is the error `2`)"), "{err}");
    let err = run_err("use std::heapless::List;\nvoid fn main() { l := own List<i32, 2>::new(); println(\"{0}\", l.items); }\n");
    assert!(err.contains("private"), "{err}");
}

// ----- Set -------------------------------------------------------------------

#[test]
fn set_basics() {
    let out = run_ok(r#"
use std::heapless::Set;
enum Color { Red, Green, Blue }
void fn main() {
    mut Set<Color> s = Set::new();
    println("{0}", s.isEmpty());
    s.add(Color::Blue);
    s.add(Color::Red);
    s.add(Color::Red);
    println("{0}", s);
    println("{0}", s.has(Color::Red));
    println("{0}", s.has(Color::Green));
    println("{0}", s.count());
    s.remove(Color::Red);
    println("{0}", s);
    foreach (c in Set::of([Color::Green, Color::Red])) { println("{0}", c); }
    println("{0}", Set<Color>::all());
    t := s;
    s.add(Color::Green);
    println("{0}", t);
}
"#);
    assert_eq!(out, "true\n{Red, Blue}\ntrue\nfalse\n2\n{Blue}\nRed\nGreen\n{Red, Green, Blue}\n{Blue}\n");
}

#[test]
fn set_operations() {
    let out = run_ok(r#"
use std::heapless::Set;
enum Day : u8 { Mon = 1, Tue, Wed, Thu, Fri, Sat, Sun }
void fn main() {
    weekend := Set::of([Day::Sat, Day::Sun]);
    work := weekend.complement();
    println("{0}", work);
    println("{0}", weekend.union(Set::of([Day::Fri])));
    println("{0}", work.intersect(Set::of([Day::Mon, Day::Sun])));
    println("{0}", work.without(Set::of([Day::Mon])));
    println("{0}", weekend == Set::of([Day::Sun, Day::Sat]));
    println("{0}", Set::of([Day::Sat]).isSubsetOf(weekend));
    println("{0}", weekend.isSubsetOf(work));
}
"#);
    assert_eq!(
        out,
        "{Mon, Tue, Wed, Thu, Fri}\n{Fri, Sat, Sun}\n{Mon}\n{Tue, Wed, Thu, Fri}\ntrue\ntrue\nfalse\n"
    );
}

#[test]
fn set_errors() {
    let err = run_err("use std::heapless::Set;\nstruct P { i32 x; }\nvoid fn main() { Set<P> s = Set::new(); }\n");
    assert!(err.contains("`P` does not have the trait `Enum`"), "{err}");
    assert!(err.contains("only enums whose variants carry no data"), "{err}");
    assert!(!err.contains("trait `Copy`"), "{err}");
    let err = run_err("use std::heapless::Set;\nenum C { A, B }\nvoid fn main() { s := Set::of([C::A]); foreach (mut c in s) { } }\n");
    assert!(err.contains("only gives copies of them through `iter()`"), "{err}");
}

// ----- the language features behind them ------------------------------------

#[test]
fn enum_index_count_from_index() {
    let out = run_ok(r#"
enum Color { Red, Green, Blue }
enum Status : u8 { Ok = 10, Bad = 20 }
usize fn variants<E>() where E : Enum { return E::count(); }
E fn lastOf<E>() where E : Enum { return E::fromIndex(E::count() - 1); }
void fn main() {
    println("{0}", Color::count());
    println("{0}", Color::fromIndex(1));
    println("{0}", Color::Blue.index());
    println("{0}", Status::Bad.index());
    println("{0}", (u8)Status::Bad);
    println("{0}", variants<Status>());
    println("{0}", lastOf<Color>());
}
"#);
    assert_eq!(out, "3\nGreen\n2\n1\n20\n2\nBlue\n");
    let err = run_err("enum Color { Red }\nvoid fn main() { println(\"{0}\", Color::fromIndex(1)); }\n");
    assert!(err.contains("Color has no variant at index 1"), "{err}");
    let err = run_err("enum C { A }\nimpl Enum for C { }\nvoid fn main() { }\n");
    assert!(err.contains("`Enum` cannot be implemented with `impl`"), "{err}");
    let err = run_err("enum S { Circle(f64), Dot }\nvoid fn main() { println(\"{0}\", S::count()); }\n");
    assert!(err.contains("exists only for enums whose variants carry no data"), "{err}");
}

#[test]
fn sliceable_and_iterable_on_own_types() {
    let out = run_ok(r#"
struct Ring { i32[4] values; usize used; }
impl Sliceable for Ring {
    type Item = i32;
    i32[] fn slice(this) { return this.values[0..<this.used]; }
}
struct Evens { i32 upTo; }
impl Iterable for Evens {
    type Iter = i32[3];
    i32[3] fn iter(this) { return [0, 2, this.upTo]; }
}
void fn main() {
    mut r := own Ring { values = [1, 2, 3, 4], used = 2 };
    println("{0}", r.slice().len);
    r[1] = 7;
    foreach (x in r) { println("{0}", x); }
    foreach (x in Evens { upTo = 4 }) { println("{0}", x); }
}
"#);
    assert_eq!(out, "2\n1\n7\n0\n2\n4\n");
    let err = run_err("struct S { i32 x; }\nimpl Sliceable for S { type Item = i32; i32 fn slice(this) { return this.x; } }\nvoid fn main() { }\n");
    assert!(err.contains("`slice` must return a read-only slice"), "{err}");
    let err = run_err("struct S { i32 x; }\nvoid fn main() { s := own S { x = 1 }; foreach (v in s) { } }\n");
    assert!(err.contains("`Sliceable` (its elements are a slice)"), "{err}");
}

#[test]
fn undefined_and_taking_elements_out() {
    let out = run_ok(r#"
struct N { string t; }
struct Bag { N[2] items; i32 count; }
void fn main() {
    mut b := own Bag { items = [N { t = "" }, N { t = "" }], count = 0 };
    unsafe {
        b.items = own [undefined; 2];
    }
    b.items[0] = own N { t = "x" };
    unsafe {
        s := own b.items[0];
        println("{0}", s.t);
    }
}
"#);
    assert_eq!(out, "x\n");
    let err = run_err("void fn main() { i32[3] a = [undefined; 3]; }\n");
    assert!(err.contains("`undefined` can only be used inside `unsafe { }`"), "{err}");
    let err = run_err("void fn main() { mut i32[2] a = [1, 2]; unsafe { a = [undefined; 2]; } println(\"{0}\", a[0]); }\n");
    assert!(err.contains("this element has no value yet"), "{err}");
    let err = run_err("void fn main() { x := undefined; }\n");
    assert!(err.contains("`undefined` can only be the value in `[undefined; count]`"), "{err}");
}

#[test]
fn panic_stops_the_program() {
    let (ok, out, err) = run("i32 fn f(i32 x) {\n    if (x > 0) { return x; }\n    panic(\"negative: \" + x.toString());\n}\nvoid fn main() { println(\"{0}\", f(3)); println(\"{0}\", f(-1)); }\n");
    assert!(!ok);
    assert_eq!(out, "3\n");
    assert!(err.contains("panic: negative: -1"), "{err}");
}

#[test]
fn unwrap_expect_and_empty_ok() {
    let out = run_ok(r#"
Result<void, string> fn check(i32 x) { if (x > 0) { return Ok(); } return Err("not positive"); }
Result<void, string> fn both(i32 a, i32 b) { try check(a); try check(b); return Ok(); }
void fn main() {
    check(1).unwrap();
    println("{0}", both(1, 2).isOk());
    println("{0}", Some(5).unwrap());
    println("{0}", i32::parse("42").expect("a number"));
}
"#);
    assert_eq!(out, "true\n5\n42\n");
    let err = run_err("void fn main() { Option<i32> n = None; println(\"{0}\", n.unwrap()); }\n");
    assert!(err.contains("panic: `unwrap()` failed: the value is `None`"), "{err}");
    let err = run_err("Result<void, string> fn f() { return Ok(1); }\nvoid fn main() { }\n");
    assert!(err.contains("`Ok()` takes no value here"), "{err}");
}

#[test]
fn heapless_example_runs() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/heapless.fl");
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(&path).output().unwrap();
    assert!(out.status.success(), "{}", strip(&out.stderr));
    let text = strip(&out.stdout);
    assert!(text.starts_with("[21, 23, 19]\n3 of 8\n"), "{text}");
    assert!(text.ends_with("gym on Thu (day 4)\n7\n"), "{text}");
}
