//! Borrows taken out of a field that keeps a borrow itself (`x := r.p;` with
//! `&'a Player p;`): they last as long as in Rust, for the owner of the data.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_fborrow_test_{}_{n}.fl", std::process::id()));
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

const ITEMS: &str = r#"use std::heap::{Box, String, List};
struct P { i32 score; String s; } impl P { i32 fn get(this) { return this.score; } void fn inc(mut this) { this.score += 1; } String fn str(this) { return this.s; } mut String fn strm(mut this) { return this.s; } }
struct R { &'a P p; i32 n; string<'a> t; } struct V { &'a mut P p; i32 n; } struct W { R r; i32 k; } struct WV { V v; i32 k; }
struct A { &P p; i32 n; } struct AM { &mut P p; i32 n; }
struct DV { &'a mut P p; i32 n; } impl Drop for DV { void fn drop(mut this) { println("dv {0}", this.p.score); } }
struct DR { &'a P p; i32 n; } impl Drop for DR { void fn drop(mut this) { println("dr {0}", this.p.score); } }
own P fn pt(i32 s) { return P { score = s, s = own String::from("txt") }; }
P fn same(P p) { return p; }
i32 fn rd(P p) { return p.score; }
void fn wr(mut P p) { p.score += 1; }
struct G { List<P> l; i32 n; } struct GR { &'a List<P> l; i32 n; } struct GA { &'a List<i32> a; i32 n; } enum E { Some2(P), None2, } struct GE { &'a E e; i32 n; }
impl R { &'a P fn give(this) { return this.p; } } impl V { mut P fn giveMut(mut this) { return this.p; } }
"#;

/// `R ...` starts with `r`, which borrows `p` for reading, `V ...` with `v`, for changing.
fn program(items: &str, body: &str) -> String {
    let start = match body.as_bytes()[0] {
        b'R' => r#"mut p := own pt(3); mut r := own R { p = &p, n = 1, t = "" };"#,
        b'V' => "mut p := own pt(3); mut v := own V { p = &mut p, n = 1 };",
        _ => return format!("{ITEMS}{items}\nvoid fn main() {{ {body} }}\n"),
    };
    format!("{ITEMS}{items}\nvoid fn main() {{ {start} {} }}\n", &body[2..])
}

type Case = (&'static str, &'static str, &'static str);

/// Programs with an error: items, the body of `main`, a part of the message.
fn rejected(cases: &[Case]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(items, body, expected)| {
            let (ok, _, err) = flint("check", &program(items, body));
            (ok || !err.contains(expected)).then(|| format!("expected `{expected}` for `{body}`, got: {}", if ok { "no error" } else { &err }))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Programs that run, and what they print (words divided by one space).
fn allowed(cases: &[Case]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(items, body, want)| {
            let (ok, _, err) = flint("check", &program(items, body));
            if !ok {
                return Some(format!("rejected `{body}`: {err}"));
            }
            let out = run_both(&program(items, body)).split_whitespace().collect::<Vec<_>>().join(" ");
            (out != *want).then(|| format!("expected `{want}` for `{body}`, got `{out}`"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn owner_stays_borrowed() {
    rejected(&[
        (r#""#, r#"R x := r.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := &r.p.score; drop(own p); println("{0}", *x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := &r.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := r.p.s; drop(own p); println("{0}", x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := same(r.p); drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := r.p.str(); drop(own p); println("{0}", x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := r; drop(own p); println("{0}", x.p.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R q := r; x := q.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R q := &r; x := q.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R w := own W { r = own r, k = 1 }; x := w.r.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := r.p; p.score = 5; println("{0}", x.score);"#, r#"cannot change `p` because it is borrowed"#),
        (r#""#, r#"R string x = r.p.s; drop(own p); println("{0}", x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R mut x := r.p; x = r.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R x := own R { p = r.p, n = 1, t = "" }; drop(own p); println("{0}", x.p.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R q := &r.p; x := &q.score; drop(own p); println("{0}", *x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"p := own pt(1); a := own A { p = &p, n = 1 }; x := a.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"p := own pt(1); a := own A { p = &p, n = 1 }; x := &a.p.score; drop(own p); println("{0}", *x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"p := own pt(1); a := own A { p = &p, n = 1 }; b := &a; x := b.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R foreach (i in 0..1) { x := r.p; z := own p; println("{0}", x.score); }"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"q0 := own pt(9); mut x := &q0; { p := own pt(1); r := own R { p = &p, n = 1, t = "" }; x = r.p; } println("{0}", x.score);"#, r#"`x` borrows `p`, which no longer exists"#),
        (r#""#, r#"ps := own [own pt(1)]; r := own [R { p = &ps[0], n = 1, t = "" }]; x := r[0].p; drop(own ps); println("{0}", x.score);"#, r#"cannot give away `ps` because `ps[..]` is borrowed"#),
        (r#""#, r#"R b := own Box::new(own r); x := b.p; drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"R match (Some(1)) { Some(k) => { x := r.p; drop(own p); println("{0}", x.score); } None => {} }"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"V x := v.p; z := own p; x.score = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V x := &mut v.p.score; z := own p; *x = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V x := v.p; z := own p; println("{0}", x.score);"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V x := &v.p.score; z := own p; println("{0}", *x);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#""#, r#"V x := v.p; println("{0}", p.score); x.score = 1;"#, r#"cannot use `p` because it is lent for changing"#),
        (r#""#, r#"V x := v.p; println("{0}", v.p.score); x.score = 1;"#, r#"cannot use `v.p.score` because `v.p` is lent for changing"#),
        (r#""#, r#"V x := v.p; v.p.score = 4; println("{0}", x.score);"#, r#"cannot change `v.p.score` because `v.p` is lent for changing"#),
        (r#""#, r#"V x := mut v.p.strm(); z := own p; x.append("a");"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V x := mut v.p.s; z := own p; x.append("a");"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V mut w := own WV { v = own v, k = 1 }; x := w.v.p; z := own p; x.score = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V q := mut v; x := q.p; z := own p; x.score = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"V q := &mut v; x := &mut q.p.score; z := own p; *x = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"mut p := own pt(1); mut a := own AM { p = &mut p, n = 1 }; x := &mut a.p.score; z := own p; *x = 1;"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#""#, r#"mut p := own pt(1); mut q := own pt(2); mut x := &mut q; { mut d := own DV { p = &mut p, n = 1 }; x = d.p; } println("{0}", x.score);"#, r#"`x` borrows `d`, which no longer exists"#),
        (r#""#, r#"V x := v.p; y := v.p; x.score = 1; y.score = 2;"#, r#"cannot lend `v.p` for changing because it is already lent for changing"#),
        (r#""#, r#"V x := v.p; p.score = 3; println("{0}", x.score);"#, r#"cannot change `p` because it is lent for changing"#),
        (r#""#, r#"ps := own G { l = own List<P>::of([own pt(1)]), n = 1 }; g := own GR { l = &ps.l, n = 1 }; x := g.l[0]; drop(own ps); println("{0}", x.score);"#, r#"cannot give away `ps` because `ps.l` is borrowed"#),
        (r#""#, r#"ps := own G { l = own List<P>::of([own pt(1)]), n = 1 }; g := own GR { l = &ps.l, n = 1 }; foreach (x in g.l) { drop(own ps); println("{0}", x.score); break; }"#, r#"cannot give away `ps` because `ps.l` is borrowed"#),
        (r#""#, r#"a := own List<i32>::of([1, 2, 3]); g := own GA { a = &a, n = 1 }; x := g.a[0..1]; drop(own a); println("{0}", x);"#, r#"cannot give away `a` because it is borrowed"#),
        (r#""#, r#"e := own E::Some2(own pt(4)); g := own GE { e = &e, n = 1 }; match (g.e) { Some2(x) => { drop(own e); println("{0}", x.score); } None2 => {} }"#, r#"cannot give away `e` because it is borrowed"#),
        (r#""#, r#"V x := v.p; q := own v; x.score = 1; println("{0}", q.n);"#, r#"cannot give away `v` because `v.p` is lent for changing"#),
        (r#""#, r#"p0 := own pt(1); r := own R { p = &p0, n = 1, t = "" }; x := r.give(); drop(own p0); println("{0}", x.score);"#, r#"cannot give away `p0` because it is borrowed"#),
        (r#""#, r#"R f := P fn() => r.p; x := f(); drop(own p); println("{0}", x.score);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#"void fn pf(mut V v) { x := v.p; y := v.p; x.inc(); y.inc(); }"#, r#"mut v0 := own pt(1); mut v := own V { p = &mut v0, n = 1 }; pf(mut v);"#, r#"cannot lend `v.p` for changing because it is already lent for changing"#),
        (r#"void fn ownp(own R r0) { mut r := own r0; p := own pt(4); r.p = &p; x := r.p; drop(own p); println("{0}", x.score); }"#, r#"p0 := own pt(1); r := own R { p = &p0, n = 1, t = "" }; ownp(own r);"#, r#"cannot give away `p` because it is borrowed"#),
        (r#"void fn ownv(own V v) { x := v.p; println("{0}", v.p.score); x.inc(); }"#, r#"mut v0 := own pt(1); v := own V { p = &mut v0, n = 1 }; ownv(own v);"#, r#"cannot use `v.p.score` because `v.p` is lent for changing"#),
        (r#"void fn ownp(own R r) { p := own pt(4); r.p = &p; x := r.p; drop(own p); println("{0}", x.score); }"#, r#"p0 := own pt(1); r := own R { p = &p0, n = 1, t = "" }; ownp(own r);"#, r#"cannot store borrowed text in `r.p`: `r` belongs to the caller, and the text may end before it"#),
        (r#"P fn bad(own R r) { mut r2 := own r; p := own pt(1); r2.p = &p; return r2.p; }"#, r#"println("");"#, r#"cannot return a borrow of local variable `p`"#),
        (r#"void fn pf(mut V v) { x := v.p; v.p.score = 3; println("{0}", x.score); }"#, r#"mut v0 := own pt(1); mut v := own V { p = &mut v0, n = 1 }; pf(mut v);"#, r#"cannot change `v.p.score` because `v.p` is lent for changing"#),
    ]);
}

#[test]
fn allowed_like_in_rust() {
    allowed(&[
        (r#""#, r#"R x := r.p; println("{0}", x.score); drop(own p);"#, r#"3"#),
        (r#""#, r#"R x := &r.n; drop(own p); println("{0}", *x);"#, r#"1"#),
        (r#""#, r#"p := own pt(1); mut x := &p; { r := own R { p = &p, n = 1, t = "" }; x = r.p; } println("{0}", x.score);"#, r#"1"#),
        (r#""#, r#"R p2 := own pt(7); x := r.p; r.p = &p2; println("{0} {1}", x.score, r.p.score);"#, r#"3 7"#),
        (r#""#, r#"R p2 := own pt(7); x := &r.p.score; r.p = &p2; println("{0} {1}", *x, r.p.score);"#, r#"3 7"#),
        (r#""#, r#"R x := r.p; r.n = 5; println("{0} {1}", x.score, r.n);"#, r#"3 5"#),
        (r#""#, r#"R k := r.p.score; drop(own p); println("{0}", k);"#, r#"3"#),
        (r#""#, r#"R c := own r.p.copy(); drop(own p); println("{0}", c.score);"#, r#"3"#),
        (r#""#, r#"V x := v.p; v.n = 4; x.score = 9; println("{0} {1}", v.p.score, v.n); println("{0}", p.score);"#, r#"9 4 9"#),
        (r#""#, r#"V { x := v.p; x.inc(); } wr(mut v.p); v.p.inc(); println("{0}", v.p.get()); drop(own p);"#, r#"6"#),
        (r#""#, r#"V x := &*v.p; y := &*v.p; println("{0} {1} {2}", x.score, y.score, v.p.score); v.p.score = 8; println("{0}", p.score);"#, r#"3 3 3 8"#),
        (r#""#, r#"R x := r.p.str(); r.n = 3; println("{0} {1}", x, rd(r.p));"#, r#"txt 3"#),
        (r#""#, r#"p := own pt(1); mut string x = ""; { r := own R { p = &p, n = 1, t = "" }; x = r.p.s; } println("{0}", x);"#, r#"txt"#),
        (r#""#, r#"mut p := own pt(1); { mut d := own DV { p = &mut p, n = 1 }; x := d.p; x.score = 5; } println("{0}", p.score);"#, r#"dv 5 5"#),
        (r#""#, r#"R x := r.p; q := own r; println("{0} {1}", x.score, q.n);"#, r#"3 1"#),
        (r#""#, r#"mut p := own pt(1); mut a := own AM { p = &mut p, n = 1 }; { x := &mut a.p.score; *x = 3; } a.n = 2; println("{0}", a.p.score);"#, r#"3"#),
        (r#""#, r#"ps := own G { l = own List<P>::of([own pt(1)]), n = 1 }; g := own GR { l = &ps.l, n = 1 }; mut t := 0; foreach (x in g.l) { t += x.score; } y := g.l[0]; h := own g; println("{0} {1} {2}", t, y.score, h.n);"#, r#"1 1 1"#),
        (r#""#, r#"p0 := own pt(1); r := own R { p = &p0, n = 1, t = "" }; mut v0 := own pt(2); mut v := own V { p = &mut v0, n = 1 }; println("{0} {1}", r.give().score, v.giveMut().score); u := mut v.giveMut(); u.inc(); v.p.inc(); println("{0}", v0.score);"#, r#"1 2 4"#),
        (r#"void fn pf(mut V v) { { x := v.p; x.inc(); } v.n = 2; y := v.p; v.n = 3; y.inc(); v.p.inc(); } P fn take(own R r) { return r.p; } mut P fn takem(own V v) { return v.p; }"#, r#"mut v0 := own pt(1); { mut v := own V { p = &mut v0, n = 1 }; pf(mut v); mut u := mut takem(own v); u.inc(); } p0 := own pt(1); r := own R { p = &p0, n = 1, t = "" }; println("{0} {1}", v0.score, take(own r).score);"#, r#"5 1"#),
    ]);
}

/// The value behind a borrow in a field has another owner.
#[test]
fn borrowed_value_is_not_given_away() {
    rejected(&[
        (r#""#, r#"V x := own v.p; println("{0} {1}", x.score, v.p.score);"#, r#"`v.p` was given away"#),
        (r#""#, r#"R x := own r.p; println("{0}", x.score);"#, r#"`own` is not needed: `&P` is copied automatically"#),
        (r#""#, r#"R x := own r.p.s; println("{0}", x);"#, r#"cannot give away `r.p.s`"#),
        (r#""#, r#"R drop(own r.p);"#, r#"`own` is not needed: `&P` is copied automatically"#),
        (r#""#, r#"p := own pt(1); a := own A { p = &p, n = 1 }; x := own *a.p; println("{0}", x.score);"#, r#"a `P` behind a pointer cannot be borrowed or given away"#),
    ]);
}

/// A `move` closure takes a borrow for changing for good, like in Rust.
#[test]
fn move_takes_the_borrow_for_good() {
    rejected(&[
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); println("{0}", v.p.score);"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V f := move i32 fn() => v.p.score; println("{0}", f()); println("{0}", v.p.score);"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); x := own v; println("{0}", x.n);"#, r#"`v` was partly given away: `v.p`"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; f(); r.score = 1; }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#""#, r#"mut p := own pt(1); r := mut p; mut f := move void fn() => { r.score += 1; }; f(); r.score = 9;"#, r#"`r` was given away and cannot be used any more"#),
        (r#""#, r#"mut p := own pt(1); r := &mut p; mut f := move void fn() => { r.score += 1; }; f(); r.score = 9;"#, r#"`r` was given away and cannot be used any more"#),
        (r#""#, r#"mut p := own pt(1); mut a := own AM { p = &mut p, n = 1 }; mut f := move void fn() => { a.p.score += 1; }; f(); println("{0}", a.p.score);"#, r#"`a.p` was given away and cannot be used any more"#),
        (r#""#, r#"mut i := 1; r := &mut i; mut f := move void fn() => { *r += 1; }; f(); println("{0}", *r);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"impl P { void fn go(mut this) { mut f := move void fn() => { this.score += 1; }; f(); this.score = 0; } }"#, r#"mut p := own pt(1); p.go();"#, r#"`this` was given away and cannot be used any more"#),
        (r#""#, r#"V foreach (i in 0..1) { mut f := move void fn() => { v.p.score += 1; }; f(); }"#, r#"`v.p` may have been given away"#),
        (r#""#, r#"V f := void fn() => { mut g := move void fn() => { v.p.score += 1; }; g(); }; f(); f();"#, r#"`f` was given away and cannot be used any more"#),
        (r#""#, r#"V if (v.n > 0) { mut f := move void fn() => { v.p.score += 1; }; f(); } println("{0}", v.p.score);"#, r#"`v.p` may have been given away"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; mut g := move void fn() => { v.p.score += 1; }; f(); g();"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V x := v.p; mut f := move void fn() => { v.p.score += 1; }; f(); x.score = 5;"#, r#"cannot give away `v.p` because it is lent for changing"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; z := own p; f();"#, r#"cannot give away `p` because it is lent for changing"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; r = own pt(5); f(); }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; f(); r.inc(); }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; f(); wr(mut r); }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"mut P fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; f(); return r; }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; x := &mut r.score; f(); *x = 1; }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(&mut P r) { mut f := move void fn() => { r.score += 1; }; x := &mut r.score; f(); *x = 1; }"#, r#"mut p := own pt(1); g(&mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; h := void fn() => { println("{0}", r.score); }; h(); f(); }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` was given away and cannot be used any more"#),
        (r#"void fn g(mut V v) { mut f := move void fn() => { v.p.score += 1; }; f(); v.n = 1; }"#, r#"mut v0 := own pt(1); mut v := own V { p = &mut v0, n = 1 }; g(mut v);"#, r#"`v` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); v.p.inc();"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); x := v.p; x.score = 1;"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); x := &v.p.score; println("{0}", *x);"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); v.p.score = 1;"#, r#"`v.p` was given away and cannot be used any more"#),
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; f(); v.p = &mut p; f();"#, r#"cannot lend `p` for changing because it is already lent for changing"#),
        (r#""#, r#"mut d0 := own pt(1); mut d := own DV { p = &mut d0, n = 1 }; mut f := move void fn() => { d.p.score += 1; }; f(); println("{0}", d.n);"#, r#"`d` was given away and cannot be used any more"#),
        (r#"void fn g(mut i32 v) { mut f := move void fn() => { v += 1; }; f(); v += 1; }"#, r#"mut i := 1; g(mut i);"#, r#"`v` was given away and cannot be used any more"#),
        (r#"void fn g(mut i32 v) { mut f := move void fn() => { v += 1; }; f(); v = 1; }"#, r#"mut i := 1; g(mut i);"#, r#"`v` was given away and cannot be used any more"#),
        (r#"void fn g(mut i32 v) { mut f := move void fn() => { v += 1; }; f(); v++; }"#, r#"mut i := 1; g(mut i);"#, r#"`v` was given away and cannot be used any more"#),
        (r#"void fn g(mut i32[] v) { mut f := move void fn() => { v[0] += 1; }; f(); v[0] = 1; }"#, r#"mut a := [1, 2]; g(mut a);"#, r#"`v` was given away and cannot be used any more"#),
        (r#"void fn g(mut P r) { if (r.score > 0) { mut f := move void fn() => { r.score += 1; }; f(); } r = own pt(2); }"#, r#"mut p := own pt(1); g(mut p);"#, r#"`r` may have been given away"#),
    ]);
}

#[test]
fn move_leaves_the_rest() {
    allowed(&[
        (r#""#, r#"V mut f := move void fn() => { v.p.score += 1; }; v.n = 7; f(); f(); println("{0}", v.n); println("{0}", p.score);"#, r#"7 5"#),
        (r#""#, r#"V mut p2 := own pt(50); mut f := move void fn() => { v.p.score += 1; }; f(); v.p = &mut p2; v.p.score += 1; f(); println("{0} {1}", v.p.score, v.n); println("{0} {1}", p.score, p2.score);"#, r#"51 1 5 51"#),
        (r#"void fn g(mut P r) { mut f := move void fn() => { r.score += 1; }; f(); f(); }"#, r#"mut p := own pt(1); g(mut p); println("{0}", p.score);"#, r#"3"#),
        (r#"void fn g(mut P r) { mut f := void fn() => { r.score += 1; }; f(); r.score += 10; }"#, r#"mut p := own pt(1); g(mut p); println("{0}", p.score);"#, r#"12"#),
        (r#""#, r#"mut p := own pt(1); { r := mut p; mut f := move void fn() => { r.score += 1; }; f(); } p.score += 1; println("{0}", p.score);"#, r#"3"#),
        (r#""#, r#"mut p := own pt(1); r := mut p; mut f := move void fn() => { r.score += 1; }; f(); p.score += 1; println("{0}", p.score);"#, r#"3"#),
        (r#""#, r#"mut p := own pt(1); mut a := own AM { p = &mut p, n = 1 }; mut f := move void fn() => { a.p.score += 1; }; a.n = 4; f(); println("{0}", a.n); println("{0}", p.score);"#, r#"4 2"#),
        (r#""#, r#"mut i := 1; r := &mut i; mut f := move void fn() => { *r += 1; }; f(); f(); println("{0}", i);"#, r#"3"#),
        (r#"impl P { void fn go(mut this) { { mut f := void fn() => { this.score += 1; }; f(); } mut g := move void fn() => { this.score += 1; }; g(); } }"#, r#"mut p := own pt(1); p.go(); println("{0}", p.score);"#, r#"3"#),
        (r#""#, r#"V foreach (i in 0..1) { mut f := void fn() => { v.p.score += 1; }; f(); } println("{0}", v.p.score);"#, r#"5"#),
        (r#""#, r#"V f := void fn() => { mut g := move void fn() => { v.p.score += 1; }; g(); }; v.n = 3; f(); println("{0}", v.n); println("{0}", p.score);"#, r#"3 4"#),
        (r#""#, r#"V x := v.p; x.score = 5; mut f := move void fn() => { v.p.score += 1; }; f(); println("{0}", p.score);"#, r#"6"#),
        (r#""#, r#"R f := move i32 fn() => r.p.score; println("{0} {1}", f(), r.p.score); q := &p; g := move i32 fn() => q.score; println("{0} {1}", g(), q.score);"#, r#"3 3 3 3"#),
        (r#""#, r#"foreach (k in 0..0) { mut l := own [own pt(1), own pt(2)]; foreach (mut x in l) { mut f := move void fn() => { x.score += 5; }; f(); } println("{0} {1}", l[0].score, l[1].score); }"#, r#"6 7"#),
        (r#""#, r#"V mut p2 := own pt(50); mut f := move void fn() => { v.p.score += 1; }; f(); v.p = &mut p2; println("{0}", v.p.score);"#, r#"50"#),
        (r#""#, r#"mut p := own pt(1); mut p2 := own pt(50); mut r := mut p; mut f := move void fn() => { r.score += 1; }; f(); r = mut p2; r.score += 1; println("{0}", r.score);"#, r#"51"#),
        (r#""#, r#"mut p := own pt(1); mut p2 := own pt(50); mut r := &mut p; mut f := move void fn() => { r.score += 1; }; f(); r = &mut p2; r.score += 1; println("{0}", r.score);"#, r#"51"#),
        (r#""#, r#"mut p := own pt(1); mut p2 := own pt(50); mut a := own AM { p = &mut p, n = 1 }; mut f := move void fn() => { a.p.score += 1; }; f(); a.p = &mut p2; a.p.score += 1; println("{0}", a.p.score);"#, r#"51"#),
        (r#""#, r#"mut d0 := own pt(1); { mut d := own DV { p = &mut d0, n = 1 }; mut f := move void fn() => { d.p.score += 1; }; f(); println("in"); } println("{0}", d0.score);"#, r#"in dv 2 2"#),
        (r#"void fn g(mut i32 v) { v += 1; mut f := move void fn() => { v += 1; }; f(); f(); }"#, r#"mut i := 1; g(mut i); println("{0}", i);"#, r#"4"#),
        (r#"void fn g(mut i32[] v) { mut f := move void fn() => { v[0] += 1; }; f(); f(); }"#, r#"mut a := [1, 2]; g(mut a); println("{0}", a);"#, r#"[3, 2]"#),
        (r#""#, r#"V mut x := own v; x2 := x.p; x2.score = 8; println("{0}", p.score);"#, r#"8"#),
    ]);
}
