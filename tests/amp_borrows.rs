//! Tests of borrows written in the type (`&i32`, `&mut Player`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_amp_test_{}_{n}.fl", std::process::id()));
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

/// What every program below may use.
const TYPES: &str = "use std::heap::{List, String, HashMap, Box}; use std::mem;
void fn inc(&mut i32 p) { *p += 1; }
void fn inc2(mut i32 p) { p += 1; }
void fn two(&mut i32 a, &mut i32 b) { *a = *b; }
void fn two2(mut i32 a, mut i32 b) { a = b; }
struct H { &mut i32 r; i32 k; }
struct Pl { i32 hp; }
";

fn both(items: &str, main: &str) -> String {
    run_both(&format!("{TYPES}{items}\nvoid fn main() {{\n{main}\n}}\n"))
}

fn wrong(items: &str, main: &str, expected: &[&str]) {
    check_err(&format!("{TYPES}{items}\nvoid fn main() {{\n{main}\n}}\n"), expected);
}

#[test]
fn reading_and_writing() {
    let out = both(
        "copy struct V { i32 x; i32 y; }
         impl V { i32 fn sum(this) { return this.x + this.y; } void fn add(mut this, V o) { this.x += o.x; this.y += o.y; } }",
        r#"
    mut a := 5; mut b := 7;
    mut r := &mut a;
    *r = 6; *r += 2;
    inc(r); inc(r); inc2(mut *r);        // lent on, `r` can be used again
    r = &mut b;                          // borrows something else now
    *r = 70;
    println("{0} {1}", a, b);
    inc(&mut a); inc2(mut a);
    &i32 z = &a; z2 := z;
    println("{0} {1}", *z, *z + *z2);
    mut v := V { x = 1, y = 2 };
    q := &mut v;
    q.x = 10; q.y += 5; q.y++; q.add(V { x = 1, y = 1 });
    println("{0} {1} {2}", q.x, (*q).y, q.sum());
    *q = V { x = 0, y = 0 };
    println("{0}", v.sum());
    mut arr := [3, 1, 2];
    ra := &mut arr;
    ra[0] = 9;
    println("{0} {1}", ra[0], ra.len);
    mut best := &arr[0];
    foreach (i in 1..<arr.len) { if (arr[i] < *best) { best = &arr[i]; } }
    println("{0}", *best);
    pick := a > b ? &mut a : &mut b;
    *pick = 0;
    println("{0} {1}", a, b);
    mut s := "abc"; t := &mut s; *t = "xyz!";
    println("{0} {1}", s, s.len());"#,
    );
    assert_eq!(out, "11 70\n13 26\n11 9 20\n0\n9 3\n1\n13 0\nxyz! 4\n");
}

#[test]
fn values_that_hold_borrows() {
    let out = both(
        "void fn change(mut H h) { *h.r = 1; h.k = *h.r; inc(h.r); }
         i32 fn look(H h) { return *h.r; }
         impl H { &mut i32 fn get(mut this) { return this.r; } &i32 fn see(this) { return this.r; } }
         Option<&mut i32> fn maybe(&mut i32 x, bool y) { if (y) { return Some(x); } return None; }
         (&mut i32, &mut i32) fn halves(mut (i32, i32) p) { return (&mut p.0, &mut p.1); }
         enum E<T> { A(&mut T), B }",
        r#"
    mut a := 5;
    { mut h := own H { r = &mut a, k = 2 }; change(mut h); *h.get() += 5; println("{0} {1} {2}", h.k, look(h), *h.see()); }
    println("{0}", a);
    mut o := own Some(&mut a);
    match (o) { Some(x) => { *x = 100; } None => {} }
    println("{0}", a);
    match (maybe(&mut a, true)) { Some(z) => { *z = 5; } None => {} }
    println("{0} {1}", a, maybe(&mut a, false).isNone());
    mut p := (1, 2);
    { h := own halves(mut p); *h.0 = 8; *h.1 += 1; }
    println("{0} {1}", p.0, p.1);
    mut x := 1; mut y := 2;
    {
        mut l := own List<&mut i32>::new();
        l.push(&mut x); l.push(&mut y);
        foreach (i in 0..<l.len()) { *l[i] += 1; }
        match (l.getMut(1)) { Some(r) => { **r = 50; } None => {} }
    }
    println("{0} {1}", x, y);
    e := own E::A(&mut x);
    match (e) { A(r) => { *r = 4; } B => {} }
    println("{0}", x);
    mut r := &mut x;
    { rr := &mut r; **rr = 5; *rr = &mut y; **rr = 6; }
    println("{0} {1}", x, y);"#,
    );
    assert_eq!(out, "1 7 7\n7\n100\n5 true\n8 3\n2 50\n4\n5 6\n");
}

/// `getMut`, `firstMut`, `orInsert`... give `&mut T`: the same code for numbers and structs.
#[test]
fn collections_lend_numbers() {
    let out = both(
        "",
        r#"
    mut l := own List<i32>::new();
    l.push(1); l.push(2);
    match (l.getMut(0)) { Some(x) => { *x += 10; } None => {} }
    *l.getMut(1).unwrap() += 5;
    r := l.lastMut().unwrap(); *r *= 2;
    println("{0} {1}", l[0], l[1]);
    mut ps := own List<Pl>::new();
    ps.push(own Pl { hp = 5 });
    match (ps.getMut(0)) { Some(p) => { p.hp += 1; } None => {} }
    g := mut ps.getMut(0).unwrap(); g.hp += 1;
    println("{0}", ps[0].hp);
    mut m := own HashMap<string, i32>::new();
    foreach (w in ["a", "b", "a"]) { *m.entry(w).orInsert(0) += 1; }
    *m.getMut("b").unwrap() += 5;
    println("{0} {1}", m["a"], m["b"]);
    n := m.getOrInsert("c", 7); *n += 1;
    println("{0}", m["c"]);
    mut ml := own HashMap<i32, List<i32>>::new();
    ml.entry(1).orInsert(own List<i32>::new()).push(5);
    println("{0}", ml[1][0]);
    mut b := own Box<i32>::new(5); q := &mut *b; *q = 7;
    println("{0}", *b);"#,
    );
    assert_eq!(out, "11 14\n7\n2 6\n8\n5\n7\n");
}

/// `&T` / `&mut T` in generic code: the same code for numbers and structs.
#[test]
fn generic_code() {
    let out = both(
        "void fn put<T>(&mut T dest, own T value) { *dest = own value; }
         &mut T fn pick<T>(&mut T a) { return a; }
         &T fn first<T>(T[] s) { return &s[0]; }
         own T fn swapIn<T>(&mut T a, own T v) { return mem::replace(mut *a, own v); }
         void fn app<T>(&mut T x, void fn(&mut T) f) { f(x); }
         void fn hp77(&mut Pl p) { p.hp = 77; }
         void fn set<T>(mut Option<&mut T> o, own T v) { match (mut o) { Some(x) => { *x = own v; } None => {} } }
         trait Bump { void fn bump(mut this); }
         impl Bump for i32 { void fn bump(mut this) { this += 1; } }
         void fn go<T>(&mut T x) where T : Bump { x.bump(); (*x).bump(); }",
        r#"
    mut n := 5; mut p := own Pl { hp = 1 };
    put(&mut n, 7); put(&mut p, own Pl { hp = 2 });
    println("{0} {1}", n, p.hp);
    *pick(&mut n) += 1; k := pick(&mut p); k.hp += 40;
    println("{0} {1}", n, p.hp);
    println("{0}", *first([4, 5]));
    mut l := own List<Pl>::new(); l.push(own Pl { hp = 3 });
    x := first(l); println("{0} {1}", x.hp, first(l).hp);
    old := swapIn(&mut n, 3); q := own swapIn(&mut p, own Pl { hp = 9 });
    println("{0} {1} {2} {3}", old, n, q.hp, p.hp);
    app(&mut n, inc); app(&mut p, hp77);
    println("{0} {1}", n, p.hp);
    { mut o := own Some(&mut n); set(mut o, 50); }
    go(&mut n); r := &mut n; r.bump();
    println("{0}", n);"#,
    );
    assert_eq!(out, "7 2\n8 42\n4\n3 3\n8 3 42 9\n4 77\n53\n");
}

#[test]
fn raw_pointers_from_the_type() {
    let out = both(
        "static i32 X = 5; unsafe i32 fn at(*const i32 p) { unsafe { return *p; } }",
        r#"
    mut a := [1, 2, 3];
    *mut i32 p = &mut a[0];
    unsafe { *(p + 1) = 20; println("{0}", at(&a[1])); }
    mut n := 1; r := &mut n;
    *mut i32 q = r;                       // a borrow becomes a pointer
    unsafe { *q = 4; println("{0} {1}", n, q == &raw mut n); }
    s := &X; println("{0}", *s);"#,
    );
    assert_eq!(out, "20\n4 true\n5\n");
}

#[test]
fn borrow_rules() {
    // A variable cannot be used while `r` may change it, nor changed while `r` reads it.
    wrong("", "mut a := 1; r := &mut a; a = 2; *r = 3;", &["cannot change `a` because it is lent for changing"]);
    wrong("", "mut a := 1; r := &mut a; println(\"{0}\", a); *r = 3;", &["cannot use `a` because it is lent for changing"]);
    wrong("", "mut a := 1; r := &a; a = 2; println(\"{0}\", *r);", &["cannot change `a` because it is borrowed"]);
    wrong("", "mut a := 1; two(&mut a, &mut a);", &["cannot lend `a` for changing because it is already lent"]);
    wrong("", "mut a := 1; r := &mut a; two(r, r);", &["cannot lend `r` for changing"]);
    wrong("", "mut a := 1; r := &mut a; two2(mut *r, mut *r);", &["cannot lend `r` for changing"]);
    wrong("", "mut a := 1; r := &mut a; s := r; *r = 1; *s = 2;", &["`r` because it is lent for changing"]);
    wrong("", "mut a := 1; r := &mut a; s := &*r; *r = 2; println(\"{0}\", *s);", &["cannot change `r` because it is borrowed"]);
    wrong("", "mut a := 1; r := &mut a; q := own r; *r = 2; *q = 3;", &["`r` was given away"]);
    wrong("", "mut a := 1; h := own H { r = &mut a, k = 2 }; a = 1; *h.r = 7;", &["cannot change `a`"]);
    wrong("", "mut x := 1; mut l := own List<&mut i32>::new(); l.push(&mut x); x = 3; println(\"{0}\", l.len());", &["cannot change `x`"]);
    wrong("", "mut l := own List<i32>::new(); l.push(4); r := l.getMut(0).unwrap(); l.push(5); *r = 6;", &["cannot lend `l` for changing"]);
    // Nothing is borrowed longer than it lives.
    wrong("", "a := 1; mut r := &a; { x := 1; r = &x; } println(\"{0}\", *r);", &["`r` borrows `x`, which no longer exists"]);
    wrong("", "mut l := own List<&i32>::new(); { x := 1; l.push(&x); } println(\"{0}\", l.len());", &["`l` borrows `x`, which no longer exists"]);
    wrong("", "mut a := 1; mut r := &mut a; { mut b := 2; rr := &mut r; *rr = &mut b; } *r = 1;", &["`r` borrows `b`, which no longer exists"]);
    wrong("&i32 fn f() { x := 1; return &x; }", "", &["cannot return a borrow of the local variable `x`"]);
    wrong("&i32 fn f(i32 x) { return &x; }", "", &["cannot return a borrow of the local variable `x`"]);
    wrong("&mut i32 fn f(&mut i32 p, &mut i32 q) { return q; }", "", &["it is not clear which parameter the result borrows from"]);
    wrong("&i32 fn g(Pl x) { return &x.hp; }", "r := g(Pl { hp = 3 }); println(\"{0}\", *r);", &["r"]);
    wrong("void fn f(&mut string s, string t) { *s = t; }", "", &["cannot store something borrowed in `*s`"]);
}

/// The same hole without `&`: the text of a new value that ends with the statement.
#[test]
fn result_borrows_a_new_value() {
    let items = "struct Q { String n; } string fn text(Q x) { return x.n; } String fn whole(Q x) { return x.n; }";
    wrong(items, r#"s := text(Q { n = own String::from("a") }); println("{0}", s);"#, &["s"]);
    wrong(items, r#"s := whole(Q { n = own String::from("a") }); println("{0}", s);"#, &["s"]);
    assert_eq!(both(items, r#"println("{0}", text(Q { n = own String::from("a") }));"#), "a\n");
}

#[test]
fn what_may_be_borrowed_and_changed() {
    wrong("", "a := 1; r := &mut a;", &["cannot lend `a` for changing because `a` is not `mut`"]);
    wrong("", "mut a := 1; r := &a; *r = 2;", &["cannot write through `r`: it is a borrow only for reading", "&mut i32 r = &mut x;"]);
    wrong("void fn f(H h) { *h.r = 1; }", "", &["cannot write through `h.r`"]);
    wrong("impl H { &mut i32 fn get(this) { return this.r; } }", "", &["cannot lend `this.r` for changing"]);
    wrong("void fn f(&mut i32 r, &mut i32 s) { r = s; }", "", &["`r` is a read-only parameter", "write `*r = ...`"]);
    wrong("mut Option<i32> fn f(mut List<i32> l) { return None; }", "", &["write `Option<&mut i32> fn ...`"]);
    wrong("static mut i32 K = 5;", "r := &mut K;", &["`K` is a `static mut`"]);
}

#[test]
fn hints() {
    wrong("", "mut a := 1; r := &mut a; i32 y = r;", &["mismatched types", "read the value behind the borrow with `*`: `*r`"]);
    wrong("", "a := 1; &i32 b = a;", &["a borrow is written with `&`: `&a`"]);
    wrong("", "mut a := 1; inc(a);", &["a borrow is written with `&`: `&mut a`"]);
    wrong("", "mut a := 1; inc(mut a);", &["write `&mut a`"]);
    wrong("", "mut a := 1; r := &mut a; inc(mut r);", &["write just `r`"]);
    wrong("", "mut a := 1; r := &mut a; inc(*r);", &["write `r` without `*`"]);
    wrong("", "mut a := 1; r := &mut a; inc2(r);", &["write `mut r`"]);
    wrong("", "a := 1; r := &a; b := r == 1;", &["cannot apply `==` to a borrow `&i32`", "`*r`"]);
    wrong("", "a := 1; n := (usize)&a;", &["cannot cast `&i32` to `usize`", "(usize)&raw const a"]);
}

/// `&Player` / `&mut Player`: written like for numbers, next to `mut Player p`.
#[test]
fn borrows_of_structs() {
    let out = both(
        "struct N { String s; List<i32> l; }
         struct C { &mut Pl r; }
         struct Slot<T> { &mut T r; }
         void fn heal(&mut Pl p) { p.hp += 10; }
         void fn heal2(mut Pl p) { p.hp += 10; }
         i32 fn see(Pl p) { return p.hp; }
         void fn text(string s) { println(\"{0}\", s); }
         impl Pl { void fn add(mut this, i32 n) { this.hp += n; } }
         impl<T> Slot<T> { void fn set(mut this, own T v) { *this.r = own v; } }
         &'a Pl fn best(&'a Pl a, &'a Pl b) { return a.hp > b.hp ? a : b; }",
        r#"
    mut a := own Pl { hp = 1 }; mut b := own Pl { hp = 50 };
    heal(&mut a);
    mut q := &mut a;
    q.hp += 5; heal(q); q.add(4);                 // lent on, `q` can be used again
    println("{0} {1} {2}", see(q), see(*q), q.hp);
    heal2(mut q); heal2(mut *q);                  // where `mut Pl` is expected
    *q = own Pl { hp = q.hp * 2 };
    q = &mut b;
    q.hp = 51;
    v := mut q; v.hp += 1;
    println("{0} {1}", a.hp, b.hp);
    println("{0}", best(&a, &b).hp);
    { c := own C { r = &mut a }; c.r.hp = 5; heal(c.r); }
    mut n := 1;
    { mut s := own Slot<i32> { r = &mut n }; s.set(5); *s.r += 1; }
    { mut s := own Slot<Pl> { r = &mut a }; s.r.hp += 1; k := s.r.hp; s.set(own Pl { hp = k + 100 }); }
    println("{0} {1}", n, a.hp);
    mut t := own N { s = own String::from("x"), l = own List<i32>::new() };
    u := &mut t;
    u.s.append("y"); u.s += "z"; u.l.push(3); u.l[0] += 1;
    w := &mut u.s; w.append("!"); text(w);
    println("{0} {1}", t.s, t.l[0]);
    {
        mut all := own List<&mut Pl>::new();
        all.push(&mut a); all.push(&mut b);
        foreach (i in 0..<all.len()) { all[i].hp = (i32)i; all[i].add(1); }
    }
    println("{0} {1}", a.hp, b.hp);
    mut bx := own Box<Pl>::new(own Pl { hp = 1 });
    heal(bx.getMut()); heal2(mut bx.getMut()); heal(&mut *bx); bx.getMut().add(1);
    println("{0}", bx.hp);"#,
    );
    assert_eq!(out, "30 30 30\n100 52\n100\n6 116\nxyz!\nxyz! 4\n1 2\n32\n");
}

/// The borrow of a `mut Option<Pl> fn` / `mut Pl fn` and `&mut Pl` fit together.
#[test]
fn both_forms_fit_together() {
    let out = both(
        "struct W { List<Pl> l; }
         impl W {
             mut Option<Pl> fn find(mut this, usize i) { return this.l.getMut(i); }
             Option<&mut Pl> fn find2(mut this, usize i) { return this.l.getMut(i); }
             mut Pl fn one(mut this) { return this.l.getMut(0).unwrap(); }
             &mut Pl fn one2(mut this) { return &mut this.one(); }
             Pl fn see(this) { return this.l[0]; }
         }
         void fn heal(mut Pl p) { p.hp += 1; }
         void fn heal2(&mut Pl p) { p.hp += 1; }
         i32 fn hp(&Pl p) { return p.hp; }",
        r#"
    mut w := own W { l = own List<Pl>::new() };
    w.l.push(own Pl { hp = 0 });
    match (w.find(0)) { Some(p) => { heal(mut p); heal2(&mut p); } None => {} }
    match (w.find2(0)) { Some(p) => { heal(mut p); heal2(p); } None => {} }
    a := mut w.one(); a.hp += 1;
    b := w.one2(); b.hp += 1; heal(mut b);
    println("{0} {1}", w.l[0].hp, hp(&w.see()));"#,
    );
    assert_eq!(out, "7 7\n");
}

/// Printing and comparing a borrow uses the value behind it, like in Rust.
#[test]
fn printed_and_compared_without_star() {
    let out = both(
        "impl Printable for Pl { void fn write(this, mut Writer out) { out.format(\"Pl({0})\", this.hp); } }
         impl Equatable for Pl { bool fn equals(this, Pl o) { return this.hp == o.hp; } }
         void fn show<T>(T x) where T : Printable { println(\"<{0}>\", x); }",
        r#"
    mut a := 26; b := 26; f := 2.5;
    r := &mut a; s := &b;
    println("{0} {0,5}|{0:X4} {1:F2}", r, &f);
    println("{0} {1} {2} {3}", r == s, r != s, r < s, r >= s);
    show(r); rr := &s; println("{0}", rr);
    x := own Pl { hp = 1 }; y := own Pl { hp = 1 };
    p := &x; q := &y;
    println("{0} {1}", p == q, p);
    o := Some(s); println("{0} {1}", o, own string::format("{0}", p));
    t := own String::from("t"); u := &t;
    println("{0} {1}", u, u == &t);"#,
    );
    assert_eq!(out, "26    26|001A 2.50\ntrue false false true\n<26>\n26\ntrue Pl(1)\nSome(26) Pl(1)\nt true\n");
    wrong("", "a := own Pl { hp = 1 }; println(\"{0}\", &a);", &["`&Pl` does not have the trait `Printable`", "add `impl Printable for Pl"]);
}

/// `match (r)` and `foreach (x in r)` look at the value behind the borrow.
#[test]
fn match_and_foreach_through_borrows() {
    let out = both(
        "enum Sh { C(i32), P(Pl), N }
         struct Up { i32 n; }
         impl Iterator for Up { type Item = i32; Option<i32> fn next(mut this) { this.n += 1; if (this.n > 2) { return None; } return Some(this.n); } }
         void fn grow(&mut i32[3] a) { foreach (mut x in a) { x += 1; } }
         i32 fn sum(&List<i32> l) { mut s := 0; foreach (x in l) { s += x; } return s; }
         void fn heal(&mut List<Pl> l) { foreach (mut p in l) { p.hp += 1; } }
         string fn kind(&Sh s) { match (s) { C(i) => { return \"circle\"; } P(p) => { return \"player\"; } N => { return \"nothing\"; } } }",
        r#"
    mut s := own Sh::P(Pl { hp = 4 }); r := &mut s;
    match (mut r) { P(p) => { p.hp += 1; } C(i) => {} N => {} }
    match (r) { P(p) => { println("{0}", p.hp); } C(i) => {} N => {} }
    *r = own Sh::C(3); println("{0}", kind(&s));
    mut a := [1, 2, 3]; grow(&mut a); println("{0}", a);
    mut l := own List<i32>::new(); l.push(4); l.push(5); println("{0}", sum(&l));
    mut ps := own List<Pl>::new(); ps.push(own Pl { hp = 1 }); heal(&mut ps); println("{0}", ps[0].hp);
    mut it := own Up { n = 0 }; ri := &mut it; foreach (c in ri) { println("{0}", c); } println("{0}", it.n);"#,
    );
    assert_eq!(out, "5\ncircle\n[2, 3, 4]\n9\n2\n1\n2\n3\n");
    wrong("", "mut a := [1, 2]; r := &a; foreach (mut x in r) { x += 1; }", &["only for reading"]);
    wrong("", "mut l := own List<i32>::new(); r := &mut l; foreach (x in r) { l.push(1); } r.push(2);", &["already lent"]);
}

/// `&5`, `&count()`, `&MAX`: the value lives to the end of the statement, with
/// `r := &count();` as long as `r`.
#[test]
fn borrows_of_new_values() {
    let items = "const i32 MAX = 9;
         struct D { i32 id; }
         impl Drop for D { void fn drop(mut this) { println(\"drop {0}\", this.id); } }
         own D fn make(i32 n) { return D { id = n }; }
         i32 fn count() { return 4; }
         i32 fn see(&D d) { return d.id; }
         void fn change(&mut D d) { d.id += 100; }
         void fn show(&i32 p) { println(\"{0}\", p); }
         void fn small(&u8 p) { println(\"{0}\", p); }
         &i32 fn same(&i32 a) { return a; }";
    let out = both(
        items,
        r#"
    show(&5); show(&count()); show(&MAX); show(&(1 + 2)); small(&7); show(same(&8));
    println("{0}", see(&make(1)));
    change(&mut make(2));
    { r := &make(3); q := &mut make(4); q.id += r.id; println("end"); }
    foreach (i in 0..1) { if (see(&make(i)) == 1) { println("one"); } }
    &u8 k = &9; m := &mut count(); *m += 1; c := &MAX; println("{0} {1} {2}", k, m, c);
    l := &[1, 2, 3]; println("{0} {1}", l[1], l.len);"#,
    );
    assert_eq!(out, "5\n4\n9\n3\n7\n8\n1\ndrop 1\ndrop 102\nend\ndrop 7\ndrop 3\ndrop 0\ndrop 1\none\n9 5 9\n2 3\n");
    let ends = "this temporary value ends at the end of the statement, but a borrow of it is kept";
    wrong(items, "r := same(&count()); println(\"{0}\", r);", &[ends]);
    wrong(items, "a := 1; mut r := &a; r = &count(); println(\"{0}\", r);", &[ends]);
    wrong(items, "mut l := own List<&i32>::new(); l.push(&count()); println(\"{0}\", l.len());", &[ends]);
    wrong("i32 fn n() { return 5; } &i32 fn f() { return &n(); }", "", &["cannot return a borrow of a temporary value"]);
    wrong("i32 fn n() { return 5; } &i32 fn f() { r := &n(); return r; }", "", &["cannot return a borrow of a new value"]);
    wrong("&mut i32 fn f() { return &mut 5; }", "", &["cannot return a borrow of a temporary value"]);
    wrong(items, "r := &own make(1);", &["`own` is not needed here"]);
    wrong("", "*const i32 p = &5;", &["`&` needs a variable, a field or an array element"]);
}

#[test]
fn struct_borrow_rules() {
    let items = "void fn heal(&mut Pl p) { p.hp += 10; } void fn heal2(mut Pl p) { p.hp += 1; }";
    wrong(items, "mut a := own Pl { hp = 1 }; heal(a);", &["takes a borrow `&mut Pl`", "write `&mut a`"]);
    wrong(items, "mut a := own Pl { hp = 1 }; heal(mut a);", &["write `&mut a`"]);
    wrong(items, "a := own Pl { hp = 1 }; q := &a; heal(q);", &["this borrow only reads"]);
    wrong(items, "a := own Pl { hp = 1 }; q := &a; heal2(mut q);", &["cannot write through `q`"]);
    wrong(items, "mut c := own Box<Pl>::new(own Pl { hp = 1 }); heal(&mut c);", &["borrow the value inside: `&mut *c`"]);
    wrong("", "mut a := own Pl { hp = 1 }; q := &a; q.hp = 5;", &["cannot write through `q`"]);
    wrong("", "mut a := own Pl { hp = 1 }; q := &mut a; b := own *q;", &["cannot be borrowed or given away"]);
    wrong("", "mut a := own Pl { hp = 1 }; q := &mut a; *q = Pl { hp = 2 };", &["must be marked `own`"]);
    wrong("", "mut a := own Pl { hp = 1 }; q := &mut a; a.hp = 3; q.hp = 5;", &["cannot change `a` because it is lent for changing"]);
    wrong("", "a := own Pl { hp = 1 }; q := &a; b := own a; println(\"{0}\", q.hp);", &["cannot give away `a` because it is borrowed"]);
    wrong("&mut Pl fn f() { mut a := own Pl { hp = 1 }; return &mut a; }", "", &["cannot return a borrow of the local variable `a`"]);
    wrong("", "mut l := own List<Pl>::new(); l.push(own Pl { hp = 1 }); q := &mut l[0]; l.push(own Pl { hp = 2 }); q.hp = 1;", &["cannot lend `l` for changing"]);
}

/// `&T[]` / `&mut T[]` = Rust's `&[T]` / `&mut [T]`, the same borrow as `T[]` / `mut T[]`.
#[test]
fn slices_with_amp() {
    let items = "i32 fn sum(&i32[] s) { mut t := 0; foreach (x in s) { t += x; } return t; }
         void fn set(&mut i32[] s) { s[0] = 9; }
         i32 fn old(i32[] s) { return s[0]; }
         void fn oldSet(mut i32[] s) { s[0] = 7; }
         T fn head<T>(&T[] s) where T : Copy { return s[0]; }
         &mut i32[] fn rest(&mut i32[] s) { return &mut s[1..$]; }
         void fn skip(&mut &i32[] s) { *s = &(*s)[1..$]; }
         struct Par { &i32[] d; usize at; }
         impl Par { i32 fn next(mut this) { v := this.d[this.at]; this.at += 1; return v; } }";
    let out = both(
        items,
        r#"
    mut a := [1, 2, 3, 4];
    println("{0} {1} {2} {3}", sum(&a), sum(&a[0..<2]), old(&a), head(&a[1..$]));
    set(&mut a); set(&mut a[2..$]); println("{0}", a);
    { s := &mut a[1..2]; s[0] = 8; println("{0} {1}", s, s.len); set(s); oldSet(mut s); foreach (mut x in s) { x += 1; } }
    { t := rest(&mut a); t[2] = 0; } println("{0}", a);
    mut l := own List<i32>::new(); l.push(1); l.push(2);
    set(&mut l); println("{0} {1}", sum(&l), sum(&l[1..$]));
    println("{0}", sum(&[1, 2, 3])); &u8[] k = &[4, 200]; println("{0}", k);
    mut v := &a[0..$]; skip(&mut v); println("{0}", v); v = &a; println("{0}", v.len);"#,
    );
    assert_eq!(out, "10 3 1 2\n[9, 2, 9, 4]\n[8, 9] 2\n[9, 8, 10, 0]\n11 2\n6\n[4, 200]\n[8, 10, 0]\n4\n");
    let out = both(
        items,
        r#"
    a := [3, 4];
    mut p := own Par { d = &a, at = 0 }; println("{0} {1}", p.next(), p.next());
    mut l := own List<&i32[]>::new(); l.push(&a); l.push(&a[1..$]);
    foreach (s in l) { println("{0}", s); }
    Option<&i32[]> o = Some(&a); match (o) { Some(s) => { println("{0}", s.len); } None => {} }
    mut m := own HashMap<string, &i32[]>::new(); m.insert("a", &a[0..0]); println("{0}", *m.get("a").unwrap());
    mut n := own List<i32>::new(); n.push(5); n.push(6);
    match (n.getMut(0..1)) { Some(s) => { s[0] = 7; } None => {} } println("{0}", n[0]);"#,
    );
    assert_eq!(out, "3 4\n[3, 4]\n[4]\n2\n[3]\n7\n");
    wrong(items, "a := [1]; set(&mut a);", &["`a` is not `mut`"]);
    wrong(items, "mut a := [1]; set(&a);", &["expected `&mut i32[]`", "`&mut a`"]);
    wrong(items, "mut a := [1]; set(mut a);", &["write `&mut a`"]);
    wrong(items, "mut a := [1]; oldSet(&mut a);", &["write `mut a`"]);
    wrong("", "mut a := [1, 2]; s := &a[0..0]; a[0] = 4; println(\"{0}\", s);", &["cannot change `a` because it is borrowed"]);
    wrong("&i32[] fn f() { a := [1, 2]; return &a; }", "", &["cannot return a borrow of the local variable `a`"]);
    wrong("struct S { i32[] d; }", "", &["cannot be a slice", "`&i32[] d;`"]);
    wrong("", "l := own List<i32[]>::new();", &["cannot be a type argument", "`&i32[]`"]);
}

/// `&5` and `&MAX` borrow a value that is there for the whole program, as in Rust.
#[test]
fn borrows_of_constant_values() {
    let out = both(
        "const i32 MAX = 7; const Pl FIRST = Pl { hp = 3 }; const string TX = \"ahoj\";
         &i32 fn five() { return &5; } &i32 fn max() { return &MAX; }
         &i32 fn pick(&i32 x) { if (*x > 3) { return x; } return &-1; }
         &string fn text() { return &TX; } &i32[] fn list() { return &[1, 2, 3]; }
         &Pl fn first() { return &FIRST; } &i32 fn hp() { return &FIRST.hp; }
         &(i32, bool) fn pair() { return &(1, true); }",
        r#"
    println("{0} {1} {2} {3}", five(), max(), pick(&2), pick(&5));
    println("{0} {1} {2} {3} {4}", text(), list(), first().hp, hp(), pair().1);
    a := 1; mut r := &a; { r = &(2 * 3 + MAX); } println("{0}", r);
    mut l := own List<&u8>::new(); l.push(&5); l.push(&250); println("{0} {1}", l[0], l[1]);"#,
    );
    assert_eq!(out, "5 7 -1 5\nahoj [1, 2, 3] 3 3 true\n13\n5 250\n");
    wrong("&String fn f() { return &String::from(\"a\"); }", "", &["cannot return a borrow of a temporary value"]);
    wrong("const i32 K = 5; &mut i32 fn f() { return &mut K; }", "", &["cannot return a borrow of a temporary value"]);
}

/// `&mut MAX` borrows a temporary copy; the compiler warns that `MAX` keeps its value.
#[test]
fn const_lent_for_changing() {
    let src = format!(
        "{TYPES}const i32 MAX = 7; const Pl FIRST = Pl {{ hp = 3 }}; const i32[2] AR = [1, 2];
         void fn show(&mut i32 x) {{ *x += 1; println(\"{{0}}\", x); }}
         void fn main() {{
             r := &mut MAX; *r = 3; println(\"{{0}} {{1}}\", r, MAX); show(&mut MAX); println(\"{{0}}\", MAX);
             q := &mut FIRST; q.hp = 9; println(\"{{0}} {{1}}\", q.hp, FIRST.hp); show(&mut FIRST.hp);
             a := &mut AR; a[0] = 5; println(\"{{0}} {{1}}\", a, AR);
         }}"
    );
    assert_eq!(run_both(&src), "3 7\n8\n7\n9 3\n4\n[5, 2] [1, 2]\n");
    let (ok, out, err) = flint("check", &src);
    assert!(ok, "{err}");
    let all = format!("{out}{err}");
    assert_eq!(all.matches("changes only a temporary copy").count(), 5, "{all}");
    assert!(all.contains("Warning") && all.contains("`MAX` keeps its value"), "{all}");
}

/// A `const` declared inside a function is a constant value like a global one.
#[test]
fn borrows_of_local_consts() {
    let out = both(
        "const i32 fn sq(i32 x) { return x * x; } enum Co { Red, Blue, Num(i32) }
         trait Tr { &i32 fn dflt(this) { const i32 K = 13; return &K; } } impl Tr for Pl {} impl Tr for H {}
         &i32 fn one() { const i32 K = 3; return &K; }
         &i32 fn sum() { const i32 A = 2; const i32 B = A * 5; return &(B + 1); }
         &i32 fn nested(bool b) { const i32 K = 7; if (b) { const i32 K2 = K + 1; return &K2; } return &-K; }
         &i32 fn called() { const i32 K = sq(5); return &K; }
         &string fn text() { const string TX = \"ahoj\"; return &TX; }
         &Pl fn player() { const i32 HP = 4; const Pl P1 = Pl { hp = HP }; return &P1; }
         &i32[] fn list() { const i32 N = 3; const i32[N] L = [N; N]; return &L; }
         &i32 fn second() { const i32[2] L = [7, 8]; return &L[1]; }
         &Co fn color() { return &Co::Blue; } &Co fn number() { const Co C = Co::Num(4); return &C; }
         &Option<i32> fn none() { const Option<i32> N = None; return &N; }
         &i32 fn generic<T>(T x) { const i32 K = 14; return &K; }",
        r#"
    println("{0} {1} {2} {3} {4}", one(), sum(), nested(true), nested(false), called());
    println("{0} {1} {2} {3}", text(), player().hp, list(), second());
    match (color()) { Co::Blue => { println("blue"); } _ => {} }
    match (number()) { Co::Num(n) => { println("{0}", n); } _ => {} }
    println("{0} {1} {2}", none().isNone(), generic(1), generic("a"));
    mut n := 1; pl := own Pl { hp = 1 }; h := own H { r = &mut n, k = 1 }; println("{0} {1}", pl.dflt(), h.dflt());
    a := 1; mut r := &a; { const i32 K = 5; r = &K; } println("{0}", r);"#,
    );
    assert_eq!(out, "3 11 8 -7 25\nahoj 4 [3, 3, 3] 8\nblue\n4\ntrue 14 14\n13 13\n5\n");
    wrong("&mut i32 fn f() { const i32 K = 3; return &mut K; }", "", &["cannot return a borrow of a temporary value"]);
    wrong("&i32 fn f(usize i) { const i32[2] L = [1, 2]; return &L[i]; }", "", &["cannot return a borrow of a temporary value"]);
    wrong("&List<i32> fn f() { const List<i32> L = own List<i32>::new(); return &L; }", "", &["cannot return a borrow of a temporary value"]);
}

/// A slice is a borrow already, so it fits `&'a T[]` without another `&`.
#[test]
fn slice_where_a_borrow_of_a_slice_is_wanted() {
    let out = run_both(r#"struct O<'a> { &'a u8[] d; }
const u8[] L = [1, 2, 3];
&'static u8[] fn l() { return L; }
&'static i32[] fn lit() { const i32[] D = [1, 7]; return D; }
&'a u8[] fn part(&'a u8[] x) { return x[0..<1]; }
u8[] fn same(u8[] x) { return x; }
&'a u8[] fn p2(string<'a> x) { return x.bytes(); }

void fn main() { u8[3] a = [1, 2, 3]; s := a[0..1]; o := own O { d = s }; p := own O { d = a[0..1] }; q := own O { d = same(a) };
 println("{0} {1} {2} {3} {4} {5} {6} {7} {8}", o.d, p.d, q.d, part(s), l(), l()[1], l()[1..$], p2("ab"), lit()); r := l(); println("{0} {1}", r.len, r[1..2]); foreach (x in l()) { println("{0}", x); } }
"#);
    assert_eq!(out, "[1, 2] [1, 2] [1, 2, 3] [1] [1, 2, 3] 2 [2, 3] [97, 98] [1, 7]\n3 [2, 3]\n1\n2\n3\n");
    // It borrows what the slice borrows.
    check_err(r#"struct O<'a> { &'a u8[] d; }  &'static u8[] fn f() { u8[2] a = [1, 2]; s := a[0..1]; return s; } void fn main() { mut u8[3] a = [1, 2, 3]; s := a[0..1]; o := own O { d = s }; a[0] = 5; println("{0}", o.d); }
"#, &["cannot return a borrow of the local variable `a`", "cannot change `a` because it is borrowed"]);
}
