//! Tests of closures that keep only the fields they use, like Rust 2021.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_cparts_test_{}_{n}.fl", std::process::id()));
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


const ITEMS: &str = r#"use std::heap::{Box, List};
use std::heap::String;
struct Pos { i32 x; i32 y; }
struct Player { String name; i32 score; Pos pos; List<i32> items; }
impl Player {
    void fn hit(mut this) { this.score -= 1; }
    i32 fn total(this) { return this.score + this.pos.x; }
}
struct Loud { String s; i32 n; }
impl Drop for Loud { void fn drop(mut this) { println("drop {0} {1}", this.s, this.n); } }
struct Pair { Loud a; Loud b; i32 k; }
own Player fn jan() { return Player { name = own String::from("Jan"), score = 0, pos = Pos { x = 1, y = 2 }, items = own List<i32>::of([1]) }; }
own Loud fn loud(string s, i32 n) { return Loud { s = own String::from(s), n = n }; }
void fn twice<F>(mut F f) where F : void FnMut() { f(); f(); }
"#;

fn runs(items: &str, body: &str, want: &str) {
    assert_eq!(run_both(&format!("{ITEMS}{items}\nvoid fn main() {{ {body} }}\n")), want, "{body}");
}

fn wrong(body: &str, expected: &str) {
    check_err(&format!("{ITEMS}\nvoid fn main() {{ mut p := own jan(); {body} }}\n"), &[expected]);
}

#[test]
fn other_fields_stay_free() {
    runs("", r#"mut p := own jan(); mut add := void fn() => { p.score += 1; }; add(); println("{0}", p.name); p.pos.x = 7; add(); println("{0} {1}", p.score, p.pos.x);"#, "Jan\n2 7\n");
    runs("", r#"mut p := own jan(); f := i32 fn() => p.pos.x + p.pos.y; p.score = 5; p.items.push(4); println("{0} {1}", f(), p.score);"#, "3 5\n");
    runs("", r#"mut p := own jan(); mut a := void fn() => { p.pos.x += 1; p.name.append("!"); }; mut b := void fn() => { p.pos.y += 10; p.items.push(2); }; a(); b(); a(); b(); println("{0} {1} {2} {3}", p.pos.x, p.pos.y, p.name, p.items.len());"#, "3 22 Jan!! 3\n");
    // The whole and a part: one borrow of the whole.
    runs("", r#"mut p := own jan(); mut f := void fn() => { p.score += 5; p.hit(); p.pos.x = p.total(); }; f(); f(); println("{0} {1}", p.score, p.pos.x);"#, "8 13\n");
    // Assignments of whole fields, tuples, `match` and `foreach`.
    runs("", r#"mut p := own jan(); mut t := own (own String::from("t"), 1); mut f := void fn() => { p.name = own String::from("Eva"); p.pos = own Pos { x = 9, y = 9 }; t.1 += 1; foreach (mut x in p.items) { x += 1; } }; f(); println("{0}", t.0); f(); println("{0} {1} {2} {3}", p.name, p.pos.x, t.1, p.items[0]);"#, "t\nEva 9 3 3\n");
}

#[test]
fn through_borrows_and_this() {
    let items = r#"impl Player {
    void fn play(mut this) {
        mut add := void fn(i32 n) => { this.score += n; };
        add(1);
        this.items.push(this.pos.y);
        add(2);
        twice(void fn() => { this.pos.x += 1; });
        println("{0} {1}", this.score, this.pos.x);
    }
}
void fn amp(&mut Player r) { mut f := void fn() => { r.score += 1; r.name.append("?"); }; f(); r.pos.x = 5; f(); println("{0} {1} {2}", r.score, r.name, r.pos.x); }
void fn kept(mut Player r) { q := mut r.pos; mut f := void fn() => { q.x += 1; }; q.y = 8; f(); println("{0} {1}", q.x, q.y); }
struct View { &'a mut Player p; i32 n; }
void fn view(mut Player r) { mut v := own View { p = &mut r, n = 1 }; mut f := void fn() => { v.p.score += 1; }; v.n = 3; f(); f(); println("{0} {1}", v.p.score, v.n); }"#;
    runs(items, "mut p := own jan(); p.play(); amp(&mut p); kept(mut p); view(mut p);", "3 3\n5 Jan?? 5\n6 8\n7 3\n");
}

#[test]
fn move_takes_only_the_field() {
    runs("", r#"mut p := own jan(); f := move void fn() => { println("{0} {1}", p.name, p.pos.x); }; p.pos.x = 50; p.items.push(1); f(); println("{0} {1}", p.pos.x, p.items.len()); p.name = own String::from("new"); println("{0}", p.name); f();"#, "Jan 1\n50 2\nnew\nJan 1\n");
    runs("", r#"p := own jan(); f := own String fn() => { return p.name; }; n := own f(); println("{0} {1}", n, p.items.len());"#, "Jan 1\n");
    // Every value is cleaned up once.
    runs("", r#"{ q := own Pair { a = own loud("a", 1), b = own loud("b", 2), k = 3 }; { f := move void fn() => { println("{0}", q.a.s); }; f(); } println("{0} {1}", q.b.n, q.k); } println("end");"#, "a\ndrop a 1\n2 3\ndrop b 2\nend\n");
    // Nothing is taken out of a value with `Drop`: the closure takes all of it.
    runs("", r#"l := own loud("l", 1); { f := move void fn() => { println("{0}", l.s); }; f(); } println("end");"#, "l\ndrop l 1\nend\n");
    // A number of it is only copied.
    runs("", r#"mut l := own loud("l", 1); f := move i32 fn() => l.n; l.n = 2; println("{0} {1}", f(), l.n);"#, "1 2\ndrop l 2\n");
}

/// An element given away out of a tuple is not cleaned up again with the tuple.
#[test]
fn parts_of_tuples_are_given_away_once() {
    let items = "struct T { (Loud, Loud) t; i32 n; }";
    runs(items, r#"a := own T { t = (own loud("a", 1), own loud("b", 2)), n = 3 }; { x := own a.t.0; println("{0}", x.n); } println("{0}", a.n);"#, "1\ndrop a 1\n3\ndrop b 2\n");
    runs(items, r#"a := own T { t = (own loud("a", 1), own loud("b", 2)), n = 3 }; { f := void fn() => { x := own a.t.1; println("{0}", x.n); }; f(); } println("{0}", a.n);"#, "2\ndrop b 2\n3\ndrop a 1\n");
}

#[test]
fn lambdas_in_lambdas() {
    runs("", r#"mut p := own jan(); mut f := void fn() => { mut g := void fn() => { p.pos.x += 1; }; g(); p.pos.y += 1; g(); }; f(); p.score = 4; f(); println("{0} {1} {2}", p.pos.x, p.pos.y, p.score);"#, "5 4 4\n");
    runs("", r#"mut p := own jan(); mut f := void fn() => { p.pos.x += 1; g := move i32 fn() => p.pos.x; h := void fn(Pos p) => { println("{0} {1}", p.x, g()); }; h(Pos { x = 70, y = 0 }); }; p.score = 1; f(); f(); println("{0}", p.name);"#, "70 2\n70 3\nJan\n");
    runs("", r#"p := own jan(); f := void fn() => { g := move void fn() => { println("{0}", p.name); }; g(); }; f(); println("{0}", p.items.len());"#, "Jan\n1\n");
}

#[test]
fn still_errors() {
    wrong(r#"mut f := void fn() => { p.score += 1; }; println("{0}", p.score); f();"#, "cannot use `p.score` because it is lent for changing");
    wrong(r#"mut f := void fn() => { p.score += 1; }; println("{0}", p.total()); f();"#, "cannot lend `p` because `p.score` is lent for changing");
    wrong(r#"f := i32 fn() => p.pos.x; p.pos = Pos { x = 1, y = 1 }; println("{0}", f());"#, "cannot change `p.pos` because `p.pos.x` is borrowed");
    wrong(r#"f := move void fn() => { println("{0}", p.name); }; f(); println("{0}", p.name);"#, "`p.name` was given away and cannot be used any more");
    wrong(r#"f := move void fn() => { println("{0}", p.name); }; f(); q := own p;"#, "given away");
    wrong(r#"mut f := void fn() => { p.hit(); }; println("{0}", p.name); f();"#, "cannot use `p` because it is lent for changing");
    wrong(r#"mut b := own Box::new(own jan()); mut f := void fn() => { b.score += 1; }; println("{0}", b.name); f();"#, "because it is lent for changing");
    wrong(r#"mut a := [1, 2]; mut f := void fn() => { a[0] += 1; }; println("{0}", a[1]); f();"#, "lent for changing");
    wrong(r#"q := own jan(); mut f := void fn() => { q.score += 1; }; f();"#, "`q`");
}

/// Generic code, elements, tuples, packed structs, `move` of a borrow.
#[test]
fn many_kinds_of_parts() {
    let items = r#"struct G<T> { T a; List<T> l; i32 n; }
void fn go<T>(mut G<T> g, T v) where T : Copy { mut f := void fn() => { g.a = v; g.l.push(v); }; g.n += 1; f(); g.n += 1; }
struct A { i32[4] arr; (i32, String) t; Option<i32> o; }
own A fn ma() { return A { arr = [1, 2, 3, 4], t = (1, own String::from("t")), o = Some(4) }; }
#[packed] struct K { u8 a; i32 b; }"#;
    runs(items, r#"mut g := own G<f64> { a = 1.0, l = own List<f64>::new(), n = 0 }; go(mut g, 5.5); println("{0} {1} {2}", g.a, g.l[0], g.n);"#, "5.5 5.5 2\n");
    runs(items, r#"mut a := own ma(); mut f := void fn() => { a.arr[$] += 1; a.arr[0]++; s := a.arr[1..$]; println("{0} {1}", s.len, a.arr.len); }; a.t.0 = 5; f(); a.t.1.append("!"); f(); println("{0} {1} {2}", a.arr, a.t.1, a.t.0);"#, "3 4\n3 4\n[3, 2, 3, 6] t! 5\n");
    runs(items, r#"mut a := own ma(); f := i32 fn() => { match (a.o) { Some(v) => { return v; } None => { return 0; } } }; a.arr[0] = 9; println("{0} {1}", f(), a.arr[0]);"#, "4 9\n");
    runs(items, r#"mut a := own ma(); r := &mut a; mut g := move void fn() => { r.arr[0] += 1; }; g(); g(); println("{0}", a.arr[0]);"#, "3\n");
    runs(items, r#"mut k := own K { a = 1, b = 2 }; mut g := void fn() => { k.b += 1; }; g(); println("{0}", k.b);"#, "3\n");
}

// ----- functions in fields, and borrows in fields ---------------------------

/// Items for the tests below: structs that hold functions and structs that hold borrows.
const HOLDERS: &str = r#"
struct P { i32 score; i32 best; }
struct V { &'a mut P p; i32 n; String t; }
struct R { &'a String s; &'a P p; i32 n; String t; }
struct A { &mut P p; i32 n; }
struct AR { &P p; i32 n; }
struct DV { &'a mut P p; &'a P q; i32 n; }
impl Drop for DV { void fn drop(mut this) { println("dv {0} {1}", this.n, this.q.score); } }
struct W { V v; i32 k; }
struct B<F> where F : void Fn() { F on; void fn() pl; i32 n; String s; }
struct M<F> where F : void FnMut() { F on; i32 n; }
struct O<F> where F : void FnOnce() { F on; i32 n; String s; }
impl<F> M<F> where F : void FnMut() {
    void fn go(mut this) { q := &mut this.n; this.on(); *q += 1; mut f := void fn() => { this.on(); }; this.n += 1; f(); }
}
void fn hi() { println("hi"); }
own String fn st(string s) { return String::from(s); }
own P fn pt(i32 s) { return P { score = s, best = 0 }; }
own V fn mkv(mut P p) { return V { p = &mut p, n = 1, t = own st("t") }; }
own B<void fn()> fn mkb() { return B { on = hi, pl = hi, n = 1, s = own st("tmp") }; }
own F fn id<F>(own F f) { return f; }
"#;

/// `s`, `p` and the values that borrow them: `v` for changing.
const V: &str = "mut p := own pt(3); mut v := own mkv(mut p);";
/// ... and `r` only for reading.
const R: &str = r#"s := own st("s"); mut p := own pt(3); mut r := own R { s = &s, p = &p, n = 1, t = own st("t") };"#;

fn holds(body: &str, want: &str) {
    runs(HOLDERS, body, want);
}

fn holds_not(body: &str, expected: &str) {
    check_err(&format!("{ITEMS}{HOLDERS}\nvoid fn main() {{ {body} }}\n"), &[expected]);
}

#[test]
fn function_in_a_field_uses_only_the_field() {
    let b = r#"k := 3; mut b := own B { on = void fn() => { println("on {0}", k); }, pl = hi, n = 1, s = own st("s") };"#;
    holds(&format!(r#"{b} f := void fn() => {{ b.on(); b.pl(); }}; b.n = 2; b.s.append("!"); f(); println("{{0}} {{1}}", b.n, b.s);"#), "on 3\nhi\n2 s!\n");
    // Outside of closures too, and the same as `(b.on)()`.
    holds(&format!(r#"{b} q := &mut b.n; b.on(); b.pl(); (b.on)(); *q = 5; println("{{0}}", b.n);"#), "on 3\nhi\non 3\n5\n");
    holds(&format!(r#"{b} r := &b; r.on(); g := void fn() => {{ r.on(); }}; g(); mkb().on();"#), "on 3\non 3\nhi\n");
    holds(&format!(r#"{b} h := move void fn() => {{ b.on(); }}; b.n = 8; h(); println("{{0}}", b.n);"#), "on 3\n8\n");
    // `FnMut`, also through `this` of a generic type.
    holds(r#"mut c := 0; { mut m := own M { on = void fn() => { c += 1; }, n = 1 }; mut f := void fn() => { m.on(); m.on(); }; m.n = 4; f(); f(); m.on(); println("{0}", m.n); } println("{0}", c);"#, "4\n5\n");
    holds(r#"mut c := 0; { mut m := own M { on = void fn() => { c += 1; }, n = 1 }; m.go(); println("{0}", m.n); } println("{0}", c);"#, "3\n2\n");
    // `FnOnce`: only the field is given away, and everything is cleaned up once.
    let o = r#"d := own loud("d", 7); mut o := own O { on = move void fn() => { x := own d; println("in {0}", x.n); }, n = 1, s = own st("t") };"#;
    holds(&format!(r#"{o} f := void fn() => {{ o.on(); }}; o.n = 3; f(); println("{{0}} {{1}}", o.n, o.s);"#), "in 7\ndrop d 7\n3 t\n");
    holds(&format!(r#"{o} o.on(); println("{{0}}", o.s);"#), "in 7\ndrop d 7\nt\n");
    // In an array, a tuple, a `Box`, and in lambdas in lambdas.
    holds(r#"bs := own [own mkb(), own mkb()]; f := void fn() => { bs[0].pl(); }; f(); bs[1].on(); x := own Box::new(own mkb()); g := void fn() => { (x.on)(); }; g(); t := own (own mkb(), 1); h := void fn() => { t.0.on(); k := void fn() => { t.0.pl(); }; k(); }; h(); println("{0}", t.1);"#, "hi\nhi\nhi\nhi\nhi\n1\n");
}

#[test]
fn function_in_a_field_still_errors() {
    holds_not("mut b := own mkb(); f := void fn() => { b.on(); }; b.on = hi; f();", "cannot change `b.on` because it is borrowed");
    holds_not("mut b := own mkb(); q := &mut b.on; b.on(); *q = hi;", "cannot use `b.on` because it is lent for changing");
    let m = "mut c := 0; mut m := own M { on = void fn() => { c += 1; }, n = 1 };";
    holds_not(&format!("{m} mut f := void fn() => {{ m.on(); }}; m.on(); f();"), "`m.on` for changing because it is already lent for changing");
    holds_not(&format!("{m} r := &m; r.on();"), "it is a borrow only for reading");
    holds_not("mut c := 0; m := own M { on = void fn() => { c += 1; }, n = 1 }; m.on();", "because `m` is not `mut`");
    let o = r#"d := own loud("d", 7); o := own O { on = move void fn() => { x := own d; }, n = 1, s = own st("t") };"#;
    holds_not(&format!("{o} o.on(); o.on();"), "`o.on` was given away");
    holds_not(&format!("{o} f := void fn() => {{ o.on(); }}; f(); o.on();"), "`o.on` was given away");
    // A method uses all of the value.
    holds_not(&format!("{m} mut f := void fn() => {{ m.go(); }}; println(\"{{0}}\", m.n); f();"), "because it is lent for changing");
}

#[test]
fn move_takes_the_borrow_in_a_field() {
    // For changing: the closure has it from now on, the rest of the struct stays.
    holds(&format!(r#"{V} mut f := move void fn() => {{ v.p.score += 1; }}; v.n = 2; v.t.append("!"); f(); f(); println("{{0}} {{1}}", v.n, v.t); println("{{0}}", p.score);"#), "2 t!\n5\n");
    holds(r#"mut p := own pt(0); mut a := own A { p = &mut p, n = 1 }; mut f := move void fn() => { a.p.score += 1; }; a.n = 5; f(); println("{0}", a.n); println("{0}", p.score);"#, "5\n1\n");
    holds(&format!(r#"{V} mut w := own W {{ v = own v, k = 1 }}; mut f := move void fn() => {{ w.v.p.score += w.k; }}; w.k = 10; w.v.n = 4; f(); f(); println("{{0}} {{1}}", w.k, w.v.n); println("{{0}}", p.score);"#), "10 4\n5\n");
    // In a lambda in a lambda.
    holds(&format!(r#"{{ {V} mut f := move void fn() => {{ mut g := void fn() => {{ v.p.score += 1; }}; g(); v.p.best += 1; }}; f(); f(); v.n = 5; println("{{0}}", v.n); println("{{0}} {{1}}", p.score, p.best); }}"#), "5\n5 2\n");
    // Only for reading: copied, so the field is free too.
    holds(&format!(r#"{R} f := move void fn() => {{ println("{{0}} {{1}}", r.s, r.p.score); }}; x := own r.t; f(); println("{{0}} {{1}} {{2}}", x, r.s, r.p.score); f();"#), "s 3\nt s 3\ns 3\n");
    // The closure keeps the old borrow when the field gets another one.
    holds(&format!(r#"{R} s2 := own st("s2"); mut p2 := own pt(1); f := move void fn() => {{ println("{{0}} {{1}}", r.s, r.p.score); }}; r.s = &s2; r.p = &p2; f(); println("{{0}} {{1}}", r.s, r.p.score);"#), "s 3\ns2 1\n");
    holds(&format!(r#"{R} p2 := own pt(1); f := move i32 fn() => r.p.score; r.p = &p2; println("{{0}}", f()); drop(own p2);"#), "3\n");
    // A type with `Drop`: a borrow for reading is copied out, one for changing takes it all.
    holds(r#"mut p := own pt(1); q := own pt(5); { mut d := own DV { p = &mut p, q = &q, n = 1 }; f := move i32 fn() => d.q.score; println("{0}", f()); d.n = 2; } println("e"); { mut d := own DV { p = &mut p, q = &q, n = 3 }; { mut f := move void fn() => { d.p.score += 1; }; f(); } println("x"); } println("{0}", p.score);"#, "5\ndv 2 5\ne\ndv 3 5\nx\n2\n");
}

/// The result may live as long as the owner of the data, not only as the struct with the borrow.
#[test]
fn lent_text_outlives_the_struct() {
    holds(r#"s := own st("s"); p := own pt(3); mut string t = ""; { r := own R { s = &s, p = &p, n = 1, t = own st("t") }; g := move string fn() => r.s; t = g(); } println("{0}", t);"#, "s\n");
    holds_not(r#"p := own pt(3); mut string t = ""; { s := own st("in"); r := own R { s = &s, p = &p, n = 1, t = own st("t") }; g := move string fn() => r.s; t = g(); } println("{0}", t);"#, "`t` borrows `s`, which no longer exists");
    holds_not(&format!(r#"{R} g := move string fn() => r.t; println("{{0}}", g());"#), "cannot return a borrow of `r.t`, which it keeps");
    check_err(
        &format!(r#"{ITEMS}{HOLDERS} string<'a> fn bad(&'a String s) {{ p := own pt(3); l := own st("local"); r := own R {{ s = &l, p = &p, n = 1, t = own st("t") }}; g := move string fn() => r.s; return g(); }} void fn main() {{ }}"#),
        &["cannot return text borrowed from the local variable `l`"],
    );
}

/// The owner of the data cannot be changed or given away while a closure may use it,
/// however the closure got the borrow.
#[test]
fn owner_stays_borrowed() {
    for how in ["", "move "] {
        // For reading.
        for call in ["i32 fn() => r.p.score", "i32 fn() => { g := move i32 fn() => r.p.score; return g(); }", "i32 fn() => { g := i32 fn() => r.p.score; return g(); }"] {
            holds_not(&format!(r#"{R} f := {how}{call}; drop(own p); println("{{0}}", f());"#), "cannot give away `p` because it is borrowed");
            holds_not(&format!(r#"{R} f := {how}{call}; p.score = 5; println("{{0}}", f());"#), "cannot change `p` because it is borrowed");
        }
        holds_not(&format!(r#"{R} f := {how}void fn() => {{ println("{{0}}", r.s); }}; drop(own s); f();"#), "cannot give away `s` because it is borrowed");
        holds_not(&format!(r#"p := own pt(3); a := own AR {{ p = &p, n = 1 }}; f := {how}i32 fn() => a.p.score; drop(own p); println("{{0}}", f());"#), "cannot give away `p` because it is borrowed");
        holds_not(&format!(r#"p := own pt(3); a := &p; f := {how}i32 fn() => a.score; drop(own p); println("{{0}}", f());"#), "cannot give away `p` because it is borrowed");
        // For changing.
        for body in ["v.p.score += 1;", "mut g := move void fn() => { v.p.score += 1; }; g();"] {
            holds_not(&format!(r#"{V} mut f := {how}void fn() => {{ {body} }}; println("{{0}}", p.score); f();"#), "cannot use `p` because it is lent for changing");
            holds_not(&format!(r#"{V} mut f := {how}void fn() => {{ {body} }}; q := own p; f();"#), "cannot give away `p` because it is lent for changing");
            holds_not(&format!(r#"{V} mut f := {how}void fn() => {{ {body} }}; println("{{0}}", v.p.score); f();"#), "`v.p");
            holds_not(&format!(r#"{V} mut f := {how}void fn() => {{ {body} }}; x := own v; f();"#), "`v.p");
        }
    }
    // The field got another borrow, but the closure still uses the first one.
    holds_not(&format!(r#"{R} p2 := own pt(1); f := move i32 fn() => r.p.score; r.p = &p2; drop(own p); println("{{0}}", f());"#), "cannot give away `p` because it is borrowed");
    // Through a function, a field and another closure.
    holds_not(&format!("{V} mut b := own id(move void fn() => {{ v.p.score += 1; }}); p.score = 1; b();"), "cannot change `p` because it is lent for changing");
    holds_not(&format!(r#"{R} b := own B {{ on = move void fn() => {{ println("{{0}}", r.p.score); }}, pl = hi, n = 1, s = own st("z") }}; drop(own p); b.on();"#), "cannot give away `p` because it is borrowed");
    holds_not(&format!(r#"{R} f := move i32 fn() => r.p.score; g := i32 fn() => f(); drop(own p); println("{{0}}", g());"#), "cannot give away `p` because it is borrowed");
    // Two closures that change the same value, and a borrow that is gone.
    holds_not(&format!("{V} mut f := move void fn() => {{ v.p.score += 1; }}; mut g := move void fn() => {{ v.p.score += 1; }}; f(); g();"), "`v.p` was given away");
    holds_not(&format!(r#"{V} mut g := move void fn() => {{ v.p.score += 1; }}; f := i32 fn() => v.p.score; println("{{0}}", f());"#), "`v.p` was given away");
    // `Drop`: all of it is taken.
    holds_not("mut p := own pt(1); q := own pt(5); mut d := own DV { p = &mut p, q = &q, n = 1 }; mut f := move void fn() => { d.p.score += 1; }; d.n = 2; f();", "`d` was given away");
}
