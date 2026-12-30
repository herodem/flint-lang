//! Tests of `string` as a copied view and of what a value borrows (hidden lifetimes).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_lifetimes_test_{}_{n}.fl", std::process::id()));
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

// ----- `string` is copied like Rust's `&str` --------------------------------

#[test]
fn string_is_copied() {
    let out = run_both(
        r#"
copy struct Tok { string text; i32 n; }
static string W = "static";
string fn get() { return W; }
void fn main() {
    a := "x";
    b := a;
    println("{0}", a + b);
    t := Tok { text = "t", n = 1 };
    u := t;
    println("{0}", t.text + u.text);
    p := (1, "pair");
    q := p;
    println("{0}", p.1 + q.1);
    println("{0}", get());
}
"#,
    );
    assert_eq!(out, "xx\ntt\npairpair\nstatic\n");
    check_err("void fn main() { a := own \"x\"; }", &["`own` is not needed"]);
    // Like a number, a `string` variable is not borrowed for changing (yet).
    check_err(
        "void fn main() { mut string s = \"a\"; mut t := mut s; }",
        &["`s` is `string`, which is always copied; it cannot be borrowed", "`s = \"...\";`"],
    );
}

// ----- a result borrows what the call was given (lifetime elision) ----------

#[test]
fn result_borrows_the_argument() {
    let out = run_both(
        r#"
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    t := view(s);
    println("{0}", t);
    drop(own s);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    t := view(s);
    drop(own s);
    println("{0}", t);
}
"#,
        &["cannot give away `s` because it is borrowed"],
    );
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    mut s := own String::from("ahoj");
    t := view(s);
    s.append("!");
    println("{0}", t);
}
"#,
        &["because it is borrowed"],
    );
}

#[test]
fn result_of_a_method_borrows_this() {
    check_err(
        r#"
struct Doc { String text; }
impl Doc { string fn title(this, string sep) { return this.text; } }
void fn main() {
    mut d := own Doc { text = own String::from("a") };
    t := d.title(" ");
    d.text = own String::from("b");
    println("{0}", t);
}
"#,
        &["because it is borrowed"],
    );
    check_err(
        "struct Doc { String text; }\nimpl Doc { string fn title(this, string sep) { return sep; } }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `sep`", "tied to `this`", "own String fn"],
    );
}

#[test]
fn text_of_a_local_cannot_be_returned() {
    check_err(
        r#"
string fn view(string s) { return s; }
string fn make() {
    s := own String::from("a");
    return view(s);
}
void fn main() { }
"#,
        &["cannot return text borrowed from the local variable `s`"],
    );
    check_err(
        r#"
string fn view(string s) { return s; }
string fn pick(string a) {
    s := own String::from("a");
    return view(s);
}
void fn main() { }
"#,
        &["cannot return text borrowed from the local variable `s`"],
    );
}

#[test]
fn borrow_cannot_outlive_a_block() {
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    mut t := "lit";
    {
        s := own String::from("ahoj");
        t = view(s);
    }
    println("{0}", t);
}
"#,
        &["`t` borrows `s`, which no longer exists"],
    );
}

// ----- structs and collections with borrowed text ---------------------------

#[test]
fn struct_with_text_borrows_its_source() {
    let out = run_both(
        r#"
struct Tok { string text; i32 n; }
own Tok fn mk(string s) { return Tok { text = s, n = 1 }; }
void fn main() {
    s := own String::from("ahoj");
    t := own mk(s);
    println("{0}", t.text);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
struct Tok { string text; i32 n; }
own Tok fn mk(string s) { return Tok { text = s, n = 1 }; }
void fn main() {
    mut t := own Tok { text = "x", n = 0 };
    {
        s := own String::from("ahoj");
        t = own mk(s);
    }
    println("{0}", t.text);
}
"#,
        &["`t` borrows `s`, which no longer exists"],
    );
}

#[test]
fn list_keeps_what_its_values_borrow() {
    let out = run_both(
        r#"
use std::heap::List;
struct Tok { string text; }
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    mut l := own List<Tok>::new();
    l.push(own Tok { text = view(s) });
    t := own l.remove(0);
    println("{0}", l.len());
    println("{0}", t.text);
}
"#,
    );
    assert_eq!(out, "0\nahoj\n");
    check_err(
        r#"
use std::heap::List;
struct Tok { string text; }
string fn view(string s) { return s; }
void fn main() {
    mut l := own List<Tok>::new();
    {
        s := own String::from("ahoj");
        l.push(own Tok { text = view(s) });
    }
    println("{0}", l.len());
}
"#,
        &["`l` borrows `s`, which no longer exists"],
    );
}

// ----- lifetimes written out: `'a` ------------------------------------------

#[test]
fn written_lifetime_ties_the_result_to_one_parameter() {
    let out = run_both(
        r#"
string<'a> fn pick(string<'a> text, string sep) { return text; }
void fn main() {
    s := own String::from("ahoj");
    mut sep := own String::from(",");
    t := pick(s, sep);
    sep.append("x");
    drop(own sep);
    println("{0}", t);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
string<'a> fn pick(string<'a> text, string sep) { return text; }
void fn main() {
    s := own String::from("ahoj");
    t := pick(s, ",");
    drop(own s);
    println("{0}", t);
}
"#,
        &["cannot give away `s` because it is borrowed"],
    );
    check_err(
        "string<'a> fn pick(string<'a> text, string sep) { return sep; }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `sep`", "`string<'a> sep`"],
    );
    let out = run_ok(
        r#"
struct Pt { i32 x; }
&'a mut Pt fn first(&'a mut Pt a, mut Pt b) { return a; }
void fn main() {
    mut p := own Pt { x = 1 };
    mut q := own Pt { x = 2 };
    r := first(&mut p, mut q);
    q.x = 5;
    r.x = 3;
    println("{0}", p.x);
}
"#,
    );
    assert_eq!(out, "3\n");
}

#[test]
fn lifetime_of_a_struct_field() {
    let src = |sig: &str| {
        format!(
            r#"
struct Lexer {{ string<'src> text; i32 pos; }}
impl Lexer {{
    {sig} fn next(mut this) {{
        if (this.pos > 0) {{ return None; }}
        this.pos += 1;
        return Some(this.text);
    }}
}}
string fn view(string s) {{ return s; }}
void fn main() {{
    src := own String::from("let x");
    mut lx := own Lexer {{ text = view(src), pos = 0 }};
    a := lx.next();
    b := lx.next();
    println("{{0}}", a);
    println("{{0}}", b);
}}
"#
        )
    };
    // The tokens borrow the text, not the lexer, which can go on.
    assert_eq!(run_both(&src("Option<string<'src>>")), "Some(let x)\nNone\n");
    // Without it the result is tied to `this` (Rust's elision).
    check_err(&src("Option<string>"), &["cannot lend `lx` for changing because it is already lent for changing"]);
    // What the method gives must really come from the text.
    check_err(
        r#"
struct L { String buf; string<'src> text; }
impl L { Option<string<'src>> fn bad(this) { return Some(view(this.buf)); } }
string fn view(string s) { return s; }
void fn main() { }
"#,
        &["the result of this function cannot borrow from `this`"],
    );
}

#[test]
fn several_borrowed_parameters_need_a_lifetime() {
    check_err(
        "string fn longer(string a, string b) { return a; }\nvoid fn main() { }",
        &["it is not clear which parameter the result borrows from: `a`, `b`", "string<'a> fn longer(string<'a> a, string<'a> b)"],
    );
    check_err(
        "struct P { i32 x; }\nmut P fn pick(mut P a, mut P b) { return a; }\nvoid fn main() { }",
        &["it is not clear which parameter", "&'a mut P fn pick(&'a mut P a, &'a mut P b)"],
    );
    // Only text that lives for the whole program: `'static`.
    let out = run_both(
        r#"
Result<i32, string<'static>> fn sum(string a, string b) {
    if (a == "") { return Err("empty"); }
    return Ok(1);
}
void fn main() {
    println("{0}", sum("", "x").or(-1));
    println("{0}", sum("a", "x").or(-1));
}
"#,
    );
    assert_eq!(out, "-1\n1\n");
    check_err(
        "Result<i32, string<'static>> fn f(string a, string b) { return Err(a); }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `a`"],
    );
    // A result that borrows nothing needs no lifetime.
    run_ok("bool fn same(string a, string b) { return a == b; }\nvoid fn main() { println(\"{0}\", same(\"a\", \"a\")); }");
}

#[test]
fn lifetime_mistakes() {
    check_err("string<'b> fn one(string<'b> x, string<'c> y) { return x; }\nvoid fn main() { }", &["the lifetime `'c` is used only once in this signature"]);
    check_err("i32<'a> fn num(string<'a> x) { return 1; }\nvoid fn main() { }", &["the lifetime `'a` stands on `i32`, which borrows nothing"]);
    check_err("struct P { i32<'a> x; }\nvoid fn main() { }", &["the lifetime `'a` stands on `i32`, which borrows nothing"]);
    check_err("struct Pt { i32 x; }\nvoid fn f(mut 'a Pt p) { }\nvoid fn main() { }", &["a lifetime is written behind `&` or in `<>`", "`&'a Pt`"]);
    check_err("struct Pt { string s; }\n'a own Pt fn g(string<'a> s) { return Pt { s = s }; }\nvoid fn main() { }", &["a lifetime is written behind `&` or in `<>`", "`own Pt<'a>`"]);
    // A local may name a lifetime too; `'a'` stays a character.
    let out = run_ok("void fn main() { mut string<'a> s = \"x\"; c := 'a'; println(\"{0}\", s); println(\"{0}\", c); }");
    assert_eq!(out, "x\na\n");
}

/// Whatever way borrowed text gets into a value, the value remembers what it
/// borrows: every function here changes `s` while something still shows its text.
#[test]
fn stored_values_remember_what_they_borrow() {
    let src = r#"
use std::heap::{Box, List, HashMap};
use std::mem;
struct Tok { string t; }
struct Two { Tok a; i32 n; }
impl Tok { own Tok fn same(own this) { return this; } }
own Tok fn mk(string s) { return Tok { t = s }; }
void fn t0() {
    mut s := own String::from("abc"); x := own Tok { t = s };
    s.append("!");
    println("{0}", x.t);
}
void fn t1() {
    mut s := own String::from("abc"); mut v := own List<Tok>::new(); v.push(own Tok { t = s });
    s.append("!");
    println("{0}", v[0].t);
}
void fn t2() {
    mut s := own String::from("abc"); x := own Two { a = Tok { t = s }, n = 1 };
    s.append("!");
    println("{0}", x.a.t);
}
void fn t3() {
    mut s := own String::from("abc"); x := own Box::new(own Tok { t = s });
    s.append("!");
    println("{0}", x.t);
}
void fn t4() {
    mut s := own String::from("abc"); mut v := own List<Option<string>>::new(); v.push(Some(s));
    s.append("!");
    println("{0}", v.len());
}
void fn t5() {
    mut s := own String::from("abc"); mut v := own List<List<Tok>>::new(); v.push(own List<Tok>::new()); v[0].push(own Tok { t = s });
    s.append("!");
    println("{0}", v[0][0].t);
}
void fn t6() {
    mut s := own String::from("abc"); mut v := own HashMap<i32, Tok>::new(); v.insert(1, own Tok { t = s });
    s.append("!");
    println("{0}", v.len());
}
void fn t7() {
    mut s := own String::from("abc"); mut v := own HashMap<i32, List<string>>::new(); v.entry(1).orInsert(own List<string>::new()).push(s);
    s.append("!");
    println("{0}", v.len());
}
void fn t8() {
    mut s := own String::from("abc"); mut v := own List<List<string>>::new(); v.push(own List<string>::new()); v.getMut(0).unwrap().push(s);
    s.append("!");
    println("{0}", v[0][0]);
}
void fn t9() {
    mut s := own String::from("abc"); mut v := own Box::new(own List<string>::new()); (*v).push(s);
    s.append("!");
    println("{0}", v[0]);
}
void fn t10() {
    mut s := own String::from("abc"); mut v := own Box::new(own Tok { t = "a" }); *v = Tok { t = s };
    s.append("!");
    println("{0}", v.t);
}
void fn t11() {
    mut s := own String::from("abc"); mut v := own List<Tok>::new(); v.push(own Tok { t = "a" }); v[0] = own Tok { t = s };
    s.append("!");
    println("{0}", v[0].t);
}
void fn t12() {
    mut s := own String::from("abc"); mut v := own [Tok { t = "a" }, Tok { t = s }];
    s.append("!");
    println("{0}", v[1].t);
}
void fn t13() {
    mut s := own String::from("abc"); mut v := own List<string>::new(); mut w := own List<string>::new(); w.push(s); mem::swap(mut v, mut w);
    s.append("!");
    println("{0}", v[0]);
}
void fn t14() {
    mut s := own String::from("abc"); mut v := own Tok { t = "a" }; old := own mem::replace(mut v, own Tok { t = s });
    s.append("!");
    println("{0}", v.t);
}
void fn t15() {
    mut s := own String::from("abc"); x := own Tok { t = s }; y := own x.same();
    s.append("!");
    println("{0}", y.t);
}
void fn t16() {
    mut s := own String::from("abc"); y := own mk(s).same();
    s.append("!");
    println("{0}", y.t);
}
void fn t17() {
    mut s := own String::from("abc"); y := own (Tok { t = s }).same();
    s.append("!");
    println("{0}", y.t);
}
void fn t18() {
    mut s := own String::from("abc"); b := own Box::new(own Tok { t = s }); y := own b.take();
    s.append("!");
    println("{0}", y.t);
}
void fn t19() {
    mut s := own String::from("abc"); mut l := own List<Tok>::new(); l.push(own Tok { t = s }); mut k := own List<string>::new(); foreach (w in l) { k.push(w.t); }
    s.append("!");
    println("{0}", k[0]);
}
void fn t20() {
    mut s := own String::from("abc"); mut l := own List<Tok>::new(); l.push(own Tok { t = s }); mut k := own List<Tok>::new(); foreach (w in l) { k.push(own w.copy()); }
    s.append("!");
    println("{0}", k[0].t);
}
void fn main() { }
"#;
    let (ok, _, err) = flint("check", src);
    assert!(!ok);
    assert_eq!(err.matches("Error:").count(), 21, "{err}");
    assert_eq!(err.matches("cannot lend `s` for changing because it is borrowed").count(), 21, "{err}");
    // A struct in a struct that keeps a borrow of a struct.
    check_err(
        "struct Pl { i32 x; }\nstruct Ho { &'a Pl p; }\nstruct Du { Ho h; i32 n; }\nvoid fn main() { mut s := own Pl { x = 1 }; v := own Du { h = Ho { p = &s }, n = 2 }; s.x = 23; println(\"{0}\", v.h.p.x); }",
        &["cannot change `s` because it is borrowed"],
    );
    check_err(
        "struct Tok { string t; }\nown Tok fn f() { s := own String::from(\"abc\"); return Tok { t = s }; }\nvoid fn main() { }",
        &["cannot return a borrow of the local variable `s`"],
    );
}

/// The borrow ends with the last use, and text of the caller can be stored and returned.
#[test]
fn stored_borrows_end_with_the_last_use() {
    let out = run_both(
        r#"
use std::heap::List;
struct Tok { string t; }
own List<Tok> fn words(string text) {
    mut out := own List<Tok>::new();
    mut rest := text;
    while (true) {
        match (rest.find(" ")) {
            Some(i) => { out.push(own Tok { t = rest[0..<i] }); rest = rest[i + 1..$]; }
            None => { out.push(own Tok { t = rest }); return out; }
        }
    }
    return out;
}
void fn main() {
    mut s := own String::from("a bc d");
    ws := own words(s);
    foreach (w in ws) { println("{0}", w.t); }
    // A list is cleaned up at the end of its block, so it borrows until then.
    drop(own ws);
    {
        mut v := own List<Tok>::new();
        v.push(own Tok { t = s });
        println("{0}", v[0].t);
    }
    k := own Tok { t = s };
    println("{0}", k.t);
    s.append("!");
    println("{0}", s);
}
"#,
    );
    assert_eq!(out, "a\nbc\nd\na bc d\na bc d\na bc d!\n");
}

/// `t.trim()` on a `String` is a method of the `string` it lends: the result borrows `t`.
#[test]
fn text_from_a_method_reached_through_deref_borrows_the_owner() {
    let src = r#"
use std::heap::List;
struct Tok { string t; }
void fn t0() {
    mut t := own String::from(" abc "); s := t.trim();
    t.append("!");
    println("{0}", s);
}
void fn t1() {
    mut t := own String::from(" abc "); string s = t.trim();
    t.append("!");
    println("{0}", s);
}
void fn t2() {
    mut t := own String::from(" abc "); s := t.get(0..2).unwrap();
    t.append("!");
    println("{0}", s);
}
void fn t3() {
    mut t := own String::from(" abc "); s := t.bytes();
    t.append("!");
    println("{0}", s.len);
}
void fn t4() {
    mut t := own String::from(" abc "); s, r := t.splitAt(2);
    t.append("!");
    println("{0}", r);
}
void fn t5() {
    mut t := own String::from(" abc "); s := t.trim().trimEnd();
    t.append("!");
    println("{0}", s);
}
void fn t6() {
    mut t := own String::from(" abc "); mut v := own List<Tok>::new(); v.push(own Tok { t = t.trim() });
    t.append("!");
    println("{0}", v.len());
}
void fn t7() {
    mut t := own String::from(" abc "); s := t.trim().bytes()[0..<2];
    t.append("!");
    println("{0}", s.len);
}
void fn main() { }
"#;
    let (ok, _, err) = flint("check", src);
    assert!(!ok);
    assert_eq!(err.matches("Error:").count(), 8, "{err}");
    assert_eq!(err.matches("cannot lend `t` for changing because it is borrowed").count(), 8, "{err}");
    check_err("string fn f() { t := own String::from(\"a\"); return t.trim(); }\nvoid fn main() { }", &["cannot return text borrowed from the local variable `t`"]);
    check_err("void fn main() { s := (own String::from(\"a\")).trim(); println(\"{0}\", s); }", &["a borrow of it is kept"]);
    let out = run_both(
        r#"
void fn main() {
    mut t := own String::from(" 12 ");
    n := i32::parse(t.trim()).or(0);
    c := own String::from(t.trim());
    t.append("!");
    t = own String::from(t.trim());
    println("{0} {1} {2}", n, c, t);
}
"#,
    );
    assert_eq!(out, "12 12 12 !\n");
}

/// `&'a this`: the result borrows the value the method is called on, also through a trait.
#[test]
fn lifetime_of_this() {
    let out = run_both(r#"use std::heap::{String, List};
struct Bag { List<String> v; }
struct BagIter { &Bag bag; usize i; }
impl Iterable for Bag { type Iter = BagIter; own BagIter fn iter(this) { return BagIter { bag = &this, i = 0 }; } }
impl Iterator for BagIter { type Item = usize; Option<usize> fn next(mut this) { if (this.i >= this.bag.v.len()) { return None; } this.i++; return Some(this.bag.v[this.i - 1].len()); } }
void fn own2<T>(T t) where T : Iterable { it := own t.iter(); }
trait Lend { string<'a> fn text(&'a this, string other); }
impl Lend for Bag { string fn text(this, string other) { return this.v[0]; } }
struct Two { String a; }
impl Two { string<'a> fn pick(&'a this, string other) { return this.a; } }
void fn main() {
    b := own Bag { v = own List<String>::of([own String::from("abc"), own String::from("x")]) };
    foreach (x in b) { println("{0}", x); }
    own2(b);
    mut string s = "";
    { o := own String::from("tmp"); s = b.text(o); }
    println("{0}", s);
    t := own Two { a = own String::from("two") };
    { o := own String::from("tmp"); s = t.pick(o); }
    println("{0}", s);
}
"#);
    assert_eq!(out, "3\n1\nabc\ntwo\n");
    check_err(r#"own T::Iter fn leak<T>(own T t) where T : Iterable { return t.iter(); }
void fn main() { }
"#, &["cannot return a borrow of the local variable `t`"]);
    check_err(r#"use std::heap::String;
trait Lend { string<'a> fn text(&'a this, string other); }
struct A { String x; }
impl Lend for A { string fn text(this, string other) { return other; } }
void fn main() { }
"#, &["the result of this function cannot borrow from `other`"]);
    check_err(r#"struct A { i32 x; }
impl A { i32 fn f(&'a this) { return 1; } void fn g() { } }
void fn main() { }
"#, &["the lifetime `'a` is used only once in this signature"]);
    check_err(r#"use std::heap::String;
struct A { String x; }
impl A { string<'a> fn f(&'a this, string o) { return this.x; } }
void fn main() { mut string s = ""; { a := own A { x = own String::from("q") }; s = a.f("z"); } println("{0}", s); }
"#, &["`s` borrows `a`, which no longer exists"]);
}

#[test]
fn error_type_of_a_supertrait_keeps_what_this_holds() {
    // The result has `'a` for the text, and its error may keep what `this` holds.
    let out = run_both(r#"trait Base { type Error; }
enum Why<E> { Bad, Other(E) }
trait Rd : Base {
    own Result<usize, Error> fn rd(mut this);
    own Result<string<'a>, Why<Error>> fn line(mut this, &'a u8[] b) {
        match (this.rd()) { Ok(n) => { return Ok(string::fromUtf8(b[0..<n]).unwrap()); } Err(e) => { return Err(Why::Other(own e)); } }
    }
}
struct S<'t> { string<'t> msg; bool ok; }
impl Base for S { type Error = string; }
impl Rd for S { Result<usize, string> fn rd(mut this) { if (this.ok) { return Ok(2); } return Err(this.msg); } }
void fn main() {
    u8[3] b = [b'a', b'b', b'c'];
    String m = own String::from("oh");
    mut s := own S { msg = m, ok = true };
    first := own s.line(&b);
    s.ok = false;
    match (first) { Ok(t) => { println("{0}", t); } Err(e) => { println("bad"); } }
    match (s.line(&b)) { Ok(t) => { } Err(why) => { match (why) { Why::Other(e) => { println("{0}", e); } Why::Bad => { } } } }
}
"#);
    assert_eq!(out, "ab\noh\n");
    check_err(r#"trait Base { type Error; }
enum Why<E> { Bad, Other(E) }
trait Rd : Base {
    own Result<usize, Error> fn rd(mut this);
    own Result<string<'a>, Why<Error>> fn line(mut this, &'a u8[] b) {
        match (this.rd()) { Ok(n) => { return Ok(string::fromUtf8(b[0..<n]).unwrap()); } Err(e) => { return Err(Why::Other(own e)); } }
    }
}
struct S<'t> { string<'t> msg; bool ok; }
impl Base for S { type Error = string; }
impl Rd for S { Result<usize, string> fn rd(mut this) { if (this.ok) { return Ok(2); } return Err(this.msg); } }
void fn main() {
    u8[3] b = [b'a', b'b', b'c'];
    mut Result<string, Why<string>> last = own Ok("");
    {
        String m = own String::from("oh");
        mut s := own S { msg = m, ok = false };
        last = own s.line(&b);
    }
    match (last) { Ok(t) => { println("{0}", t); } Err(e) => { println("bad"); } }
}
"#, &["`last` borrows `m`, which no longer exists"]);
}
