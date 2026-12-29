//! Tests of types with several lifetimes (`struct Pair<'a, 'b>`) and of traits with lifetimes.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_twolt_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(cmd.split(' '))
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
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let out = run_ok(src);
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, native, err) = flint("run", src);
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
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

const PAIR: &str = r#"use std::heap::{ String, List, Box };
struct Pair<'a, 'b> { string<'a> first; string<'b> second; }
struct Words<'x> { string<'x> all; usize at; }
impl Words<'x> { string<'x> fn next(mut this) { this.at += 1; return this.all[this.at - 1..<this.at]; } }
struct Access<'r, 'x> { &'r mut Words<'x> words; }
enum Either<'a, 'b> { Left(string<'a>), Right(string<'b>), Both { string<'a> l, string<'b> r } }
"#;

fn with(items: &str, body: &str) -> String {
    format!("{PAIR}{items}\nvoid fn main() {{\n{body}\n}}\n")
}

/// Accepted, and prints `want`.
fn ok(items: &str, body: &str, want: &str) {
    assert_eq!(run_both(&with(items, body)), want, "{body}");
}

fn err(items: &str, body: &str, expected: &[&str]) {
    check_err(&with(items, body), expected);
}

#[test]
fn each_text_is_followed_by_itself() {
    let left = "string<'a> fn left(Pair<'a, 'b> p) { return p.first; }";
    // `b` ends before `l`, which borrows only `a`.
    ok(left, r#"a := own String::from("left"); mut string l = "";
    { b := own String::from("right"); p := own Pair { first = a, second = b }; l = left(p); }
    println("{0}", l);"#, "left\n");
    err(left, r#"b := own String::from("left"); mut string l = "";
    { a := own String::from("right"); p := own Pair { first = a, second = b }; l = left(p); }
    println("{0}", l);"#, &["`l` borrows `a`, which no longer exists"]);
    // The same without a function, through a field.
    ok("", r#"a := own String::from("left"); mut string l = "";
    { b := own String::from("right"); p := own Pair { first = a, second = b }; l = p.first; }
    println("{0}", l);"#, "left\n");
    err("", r#"a := own String::from("left"); mut string l = "";
    { b := own String::from("right"); p := own Pair { first = a, second = b }; l = p.second; }
    println("{0}", l);"#, &["`l` borrows `b`, which no longer exists"]);
}

#[test]
fn wrong_lifetime_in_a_result() {
    err("string<'a> fn left(Pair<'a, 'b> p) { return p.second; }", "", &["the result of this function cannot borrow from `p`", "`'a`"]);
    err("own Pair<'b, 'a> fn turn(Pair<'a, 'b> p) { return Pair { first = p.first, second = p.second }; }", "", &["the lifetimes of the result do not fit"]);
    ok("own Pair<'b, 'a> fn turn(Pair<'a, 'b> p) { return Pair { first = p.second, second = p.first }; }", r#"q := own turn(Pair { first = "1", second = "2" }); println("{0}{1}", q.first, q.second);"#, "21\n");
    err("impl Pair { string<'a> fn get(this) { return this.second; } }", "", &["the result of this function cannot borrow from `this`"]);
    // The names of the `impl` count, not those of the struct.
    ok("impl Pair<'x, 'y> { string<'y> fn get(this) { return this.second; } }", r#"a := own String::from("s"); mut string l = "";
    { b := own String::from("f"); p := own Pair { first = b, second = a }; l = p.get(); }
    println("{0}", l);"#, "s\n");
}

#[test]
fn fields_keep_their_lifetime() {
    err("impl Pair { void fn both(mut this) { this.first = this.second; } }", "", &["cannot store"]);
    ok("impl Pair { void fn short(mut this) { this.first = this.first[0..<1]; } }", r#"mut p := own Pair { first = "abc", second = "d" }; p.short(); println("{0}", p.first);"#, "a\n");
}

#[test]
fn enums_with_two_lifetimes() {
    let get = "string<'a> fn left(Either<'a, 'b> e, string<'a> or) { match (e) { Left(s) => { return s; } Right(s) => { return or; } Both { l, r } => { return l; } } }";
    ok(get, r#"a := own String::from("left"); mut string l = "";
    { b := own String::from("right"); e := own Either::Both { l = a, r = b }; l = left(e, "none"); }
    println("{0}", l);"#, "left\n");
    err(&get.replace("Right(s) => { return or; }", "Right(s) => { return s; }"), "", &["the result of this function cannot borrow from `e`"]);
}

#[test]
fn what_is_behind_a_borrow_outlives_it() {
    // `'x` comes out of `&'r mut Words<'x>` through `mut this`, `'r` does not (like in Rust).
    let get = "impl Access { string<'x> fn next(mut this) { return this.words.next(); } string<'x> fn all(this) { return this.words.all; } }";
    ok(get, r#"s := own String::from("abc"); mut w := own Words { all = s, at = 0 };
    mut a := own Access { words = &mut w }; x := a.next(); y := a.next(); z := a.all();
    w.at = 9;
    println("{0}{1}{2}{3}", x, y, z, w.at);"#, "ababc9\n");
    err("impl Access { string<'r> fn next(mut this) { return this.words.next(); } }", "", &["the result cannot borrow for `'r`"]);
    err("impl Access { &'r mut Words<'x> fn give(mut this) { return this.words; } }", "", &["the result cannot borrow for `'r`"]);
    ok("impl Access { &'r mut Words<'x> fn give(own this) { return this.words; } }", r#"mut w := own Words { all = "abc", at = 0 };
    a := own Access { words = &mut w }; q := a.give(); q.at = 2;
    println("{0}", w.next());"#, "c\n");
    // `&'b Token<'a>`: the text outlives the borrow of the token.
    ok("string<'x> fn text(&Words<'x> w) { return w.all; }", r#"s := own String::from("abc"); mut string l = "";
    { w := own Words { all = s, at = 0 }; l = text(&w); }
    println("{0}", l);"#, "abc\n");
}

#[test]
fn declarations() {
    let bad = |src: &str, expected: &[&str]| check_err(&format!("{src}\nvoid fn main() {{ }}\n"), expected);
    bad("struct P { string<'a> f; string<'b> s; }", &["struct P<'a, 'b>"]);
    bad("struct P<'a, 'b> { string<'a> f; string<'c> s; }", &["`'c`"]);
    bad("struct P<'a, 'b> { string<'a> f; string<'b> s; string t; }", &["`string` borrows, so its lifetime must be named"]);
    bad("struct P<'a, 'b> { string<'a> f; string<'b> s; }\nstring<'a> fn g(P<'a> p) { return p.f; }", &["2 lifetimes"]);
    bad("struct P<'a, 'b> { string<'a> f; string<'b> s; }\nstring fn g(P p) { return p.f; }", &["string<'a> fn g(P<'a, 'b> p)"]);
    // With one lifetime the declaration may be left out.
    let out = run_both("struct A<'a> { string<'a> t; }\nstruct B { string<'a> t; }\nstruct C { string t; }\nvoid fn main() { a := own A { t = \"a\" }; b := own B { t = a.t }; c := own C { t = b.t }; println(\"{0}\", c.t); }\n");
    assert_eq!(out, "a\n");
}

#[test]
fn old_forms_show_the_new_one() {
    let bad = |src: &str, expected: &str| check_err(&format!("struct Pt {{ i32 x; }}\n{src}\nvoid fn main() {{ }}\n"), &["a lifetime is written behind `&` or in `<>`", expected]);
    bad("'a Pt fn f('a Pt p) { return p; }", "`&'a Pt`");
    bad("'a mut Pt fn f('a mut Pt p) { return p; }", "`&'a mut Pt`");
    bad("'a string fn f('a string s) { return s; }", "`string<'a>`");
    bad("struct V { 'a mut Pt p; }", "`&'a mut Pt`");
    bad("struct V { i32 x; }\nimpl V { 'a V fn f('a this) { return this; } }", "`&'a V`");
}

const READ: &str = r#"
trait Read<'a> {
    type Error;
    own Result<string<'a>, Error> fn text(mut this);
    own Result<string<'a>, Error> fn second(mut this) { try this.text(); return this.text(); }
}
impl Read<'x> for Words<'x> {
    type Error = i32;
    Result<string<'x>, i32> fn text(mut this) { return Ok(this.next()); }
}
impl Read<'x> for Access<'r, 'x> {
    type Error = i32;
    Result<string<'x>, i32> fn text(mut this) { return Ok(this.words.next()); }
}
own Result<string<'t>, R::Error> fn read<R>(own R r) where R : Read<'t> { mut q := own r; return q.second(); }
"#;

#[test]
fn traits_with_lifetimes() {
    // The text outlives the reader; of the two lifetimes of `Access` only that of the text is kept.
    ok(READ, r#"s := own String::from("abcdef"); mut string l = "";
    { l = read(own Words { all = s, at = 0 }).unwrap(); }
    mut w := own Words { all = s, at = 2 };
    x := read(own Access { words = &mut w }).unwrap();
    w.at = 0;
    y := read(own Access { words = &mut w }).unwrap();
    println("{0}{1}{2}", l, x, y);"#, "bdb\n");
}

/// `&this` and `&mut this` are `this` and `mut this` written like a parameter `&T p`.
#[test]
fn this_written_with_a_borrow() {
    let out = run_both(r#"struct P { i32 x; }
struct View<'a> { &'a P p; }
trait Twice { i32 fn twice(&this); void fn up(&mut this); }
impl Twice for i32 { i32 fn twice(&this) { return *this * 2; } void fn up(&mut this) { *this += 1; (*this)++; } }
i32 fn rd(&P p) { return p.x; } i32 fn rd0(P p) { return p.x; } void fn ch(&mut P p) { p.x = 5; } void fn ch0(mut P p) { p.x = 6; }
impl P {
  i32 fn a(&this) { return rd(this) + rd0(this) + rd(&this) + rd(&*this) + (*this).x; }
  void fn c(&mut this) { ch(this); this.x += 1; ch(&mut this); ch(&mut *this); ch0(mut this); ch0(mut *this); (*this).x += 1; }
  &P fn same(&this) { return this; }
  own View fn view(&this) { return View { p = this }; }
  own View<'a> fn view2(&'a this, &P other) { return View { p = this }; }
  void fn set(&mut this, i32 n) { *this = own P { x = n }; }
}
void fn main() { mut p := own P { x = 1 }; println("{0}", p.a()); p.c(); println("{0} {1} {2} {3}", p.x, p.same().x, p.view().p.x, p.view2(&p).p.x); p.set(9); println("{0}", p.x); mut n := 4; n.up(); println("{0}", n.twice()); }
"#);
    assert_eq!(out, "5\n7 7 7 7\n9\n12\n");
    let bad = |src: &str, expected: &[&str]| check_err(&format!("{src}\nvoid fn main() {{ }}\n"), expected);
    bad("struct P { i32 x; } impl P { i32 fn a(&own this) { return this.x; } }", &["write `own this` (the value itself) or `&this` (a borrow of it)"]);
    bad("struct P { i32 x; } impl P { void fn a(&this) { this.x = 1; } }", &["cannot change"]);
    bad("struct P { i32 x; } void fn ch(&mut P p) { p.x = 1; } impl P { void fn a(&this) { ch(this); } }", &["for changing"]);
    // Without `&` it is written at the use, like for a parameter `P p`.
    bad("struct P { i32 x; } i32 fn rd(&P p) { return p.x; } impl P { i32 fn a(this) { return rd(this); } }", &["write `&this`"]);
}
