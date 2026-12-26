//! Tests of the methods of slices (`first`, `get(1..<3)`, `swap`...), impls for
//! every slice (`impl<T> X for T[]`), `Option<T[]>` and slices reached through `Deref`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_slices_test_{}_{n}.fl", std::process::id()));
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

#[test]
fn arrays_and_slices_have_the_methods() {
    let out = run_both(
        r#"
i32 fn main() {
    mut i32[4] a = [1, 2, 3, 4];
    println("{0}", a.first());
    println("{0}", a.isEmpty());
    println("{0}", a[1..<3].last());
    a.swap(0, 3);
    a.reverse();
    println("{0}", a);
    a[0..<2].reverse();
    println("{0}", a);
    println("{0}", a.contains(3));
    println("{0}", a.indexOf(4));
    println("{0}", a.get(1));
    println("{0}", a.get(9));
    println("{0}", a.get(1..<3));
    println("{0}", a.get(1..9));
    println("{0}", " hi ".trim());
    println("{0}", 'a'.toAsciiUppercase());
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"Some(1)
false
Some(3)
[1, 3, 2, 4]
[3, 1, 2, 4]
true
Some(3)
Some(1)
None
Some([1, 2])
None
hi
A
"#
    );
}

#[test]
fn lists_user_types_and_impls_for_every_slice() {
    let out = run_both(
        r#"
use std::heap::{List, String, Box, HashMap};
trait Sum { i32 fn total(this); own String fn show(this) { return String::from("default"); } }
impl Sum for i32[] {
    i32 fn total(this) { mut t := 0; foreach (x in this) { t += x; } return t; }
}
trait Twice { type Out; usize fn twice(this); }
impl<T> Twice for T[] { type Out = T; usize fn twice(this) { return this.len * 2; } }

trait Shuffle { void fn rotate(mut this); }
impl<T> Shuffle for T[] {
    void fn rotate(mut this) {
        if (this.len < 2) { return; }
        foreach (i in 0..<this.len - 1) { this.swap(i, i + 1); }
    }
}
struct Bag { List<String> items; }
impl Deref for Bag { type Target = String[]; String[] fn deref(this) { return this.items.slice(); } }
impl DerefMut for Bag { mut String[] fn derefMut(mut this) { return this.items[0..$]; } }

usize fn gen<T>(T[] xs) { return xs.twice() + (xs.isEmpty() ? 0 : 1); }
void fn turn<T>(mut T[] xs) { xs.reverse(); }
usize fn bound<S>(S s) where S : Twice { return s.twice(); }

own List<String> fn words() {
    mut l := own List<String>::new();
    foreach (w in ["a", "b", "c"]) { l.push(own String::from(w)); }
    return l;
}

i32 fn main() {
    mut List<i32> l = own List::of([1, 2, 3, 4, 5]);
    println("{0} {1} {2}", l.first(), l.last(), l.get(2));
    println("{0} {1}", l.get(1..<3), l.get(1..3));
    println("{0} {1} {2}", l.get(..<2), l.get(3..), l.get(..));
    println("{0} {1} {2}", l.get(4..<9), l.get(..2), l.get(..9));
    println("{0} {1} {2}", l.total(), l.twice(), l.show());
    l.swap(0, 4); l.reverse(); l.rotate();
    println("{0} {1} {2}", l, l.contains(3), l.indexOf(9));
    println("{0} {1}", l.len(), l.isEmpty());
    match (l.getMut(1..<3)) { Some(s) => { s[0] = 77; s.reverse(); } None => {} }
    println("{0}", l);
    println("{0} {1}", gen(l), gen(l[0..<1]));
    turn(mut l);
    println("{0}", l);
    println("{0}", bound(l[0..<2]));
    mut b := own Bag { items = own words() };
    b.reverse(); b.swap(0, 1);
    println("{0} {1} {2}", b.first(), b.last(), b.get(1..));
    match (b.getMut(0)) { Some(s) => { s.append("!!"); } None => {} }
    match (b.lastMut()) { Some(s) => { s.append("??"); } None => {} }
    println("{0} {1}", b.items, b.twice());
    part := l.get(1..<4).unwrap();
    println("{0} {1} {2}", part, part.len, part.total());
    s := own " Abc ".trim().toAsciiUppercase();
    println("{0} {1}", s, s.startsWith("AB"));
    mut arr := own [own String::from("x"), own String::from("y")];
    arr.swap(0, 1);
    println("{0} {1}", arr, arr.contains(String::from("y")));
    mut grid := [[1, 2], [3, 4]];
    grid[1].reverse(); grid.reverse();
    println("{0} {1}", grid, grid.first());
    e := own List<String>::new();
    println("{0} {1}", e.first(), e.get(0..<0));
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"Some(1) Some(5) Some(3)
Some([2, 3]) Some([2, 3, 4])
Some([1, 2]) Some([4, 5]) Some([1, 2, 3, 4, 5])
None Some([1, 2, 3]) None
15 10 default
[4, 3, 2, 5, 1] true None
5 false
[4, 2, 77, 5, 1]
11 3
[1, 5, 77, 2, 4]
4
Some(b) Some(a) Some([c, a])
[b!!, c, a??] 6
[5, 77, 2] 3 84
ABC true
[y, x] true
[[4, 3], [1, 2]] Some([4, 3])
None Some([])
"#
    );
}

#[test]
fn heapless_lists_have_the_methods() {
    let out = run_both(
        r#"
use std::heapless::{List};
i32 fn main() {
    mut List<i32, 8> l = own List::of([3, 1, 2]);
    l.reverse(); l.swap(0, 2);
    println("{0} {1} {2} {3}", l, l.first(), l.get(1..), l.contains(2));
    match (l.firstMut()) { Some(x) => { println("{0}", *x); } None => {} }
    println("{0}", l.indexOf(2));
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"[3, 1, 2] Some(3) Some([1, 2]) true
3
Some(2)
"#
    );
}

#[test]
fn options_of_slices() {
    let out = run_both(
        r#"
use std::heap::{List, String};
struct W { i32[4] a; List<i32> l; }
impl W {
    Option<i32[]> fn arr(this) { return Some(this.a); }
    Option<i32[]> fn list(this) { return Some(this.l); }
    mut Option<i32[]> fn arrMut(mut this) { return Some(mut this.a); }
    Option<i32[]> fn part(this, usize n) { if (n > 4) { return None; } return this.a.get(0..<n); }
    mut Option<i32[]> fn partMut(mut this, usize n) { return this.l.getMut(0..<n); }
}
struct P { String n; }
impl Printable for P { void fn write(this, mut Writer out) { out.write(this.n); } }
i32 fn main() {
    b := own List::of([1, 2, 3]);
    c := own [own String::from("a"), own String::from("b")];
    println("{0}", c.first() == c.last());
    x := c.get(0..<1);
    println("{0} {1}", x.isSome(), x);
    t := b.get(5..).or(b[0..<1]);
    println("{0}", t);
    s := "héllo".get(0..<1).or("?");
    println("{0} {1}", s, c.get(1));
    y := c.get(7).or(c[0]);
    println("{0} {1}", y, y.len());
    println("{0}", c.first().or(c[1]));
    mut w := own W { a = [1, 2, 3, 4], l = own List::of([5, 6, 7]) };
    println("{0} {1} {2} {3}", w.arr(), w.list(), w.part(2), w.part(9));
    match (w.arrMut()) { Some(m) => { m.swap(0, 3); m[1] = 50; } None => {} }
    w.partMut(2).unwrap().reverse();
    println("{0} {1}", w.a, w.l);
    ps := own [P { n = own String::from("p1") }, P { n = own String::from("p2") }];
    println("{0} {1} {2}", ps, ps.get(1..), ps.last());
    n := b.first().unwrap();
    println("{0}", n);
    foreach (q in b.get(1..).unwrap()) { println("{0}", q); }
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"false
true Some([a])
[1]
h Some(b)
a 1
a
Some([1, 2, 3, 4]) Some([5, 6, 7]) Some([1, 2]) None
[4, 50, 3, 1] [6, 5, 7]
[p1, p2] Some([p2]) Some(p2)
1
2
3
"#
    );
}

#[test]
fn a_list_given_to_a_generic_slice_parameter() {
    let out = run_both(
        r#"
use std::heap::{List};
trait Twice { usize fn twice(this); }
impl<T> Twice for T[] { usize fn twice(this) { return this.len * 2; } }
usize fn gen<T>(T[] xs) { return xs.twice(); }
i32 fn main() {
    mut List<i32> l = own List::of([1, 2, 3, 4, 5]);
    a := [1, 2];
    println("{0}", gen(a));
    println("{0}", gen(l[0..<1]));
    println("{0}", gen(l));
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"4
2
10
"#
    );
}

#[test]
fn numbers_are_copied_out_of_the_option() {
    let out = run_both(
        r#"
use std::heap::{List};
i32 fn main() {
    mut a := own List::of([1, 2]);
    r := a.first().or(5);
    u := a.first().unwrap();
    a[0] = 7;
    o := a.get(0);
    a[0] = 8;
    println("{0} {1} {2}", r, u, o);
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"1 1 Some(7)
"#
    );
}

#[test]
fn push_while_a_part_is_kept() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    mut l := own List::of([1, 2]); s := l.get(0..<1); l.push(3); println("{0}", s);
    return 0;
}
"#,
        &["cannot lend `l` for changing because it is borrowed"],
    );
}

#[test]
fn push_while_the_first_is_kept() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    mut l := own List::of([own String::from("a")]); s := l.first(); l.push(own String::from("b")); println("{0}", s);
    return 0;
}
"#,
        &["cannot lend `l` for changing because it is borrowed"],
    );
}

#[test]
fn write_while_a_part_is_kept() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    mut a := [1, 2, 3]; s := a.get(0..<2).unwrap(); a[0] = 9; println("{0}", s);
    return 0;
}
"#,
        &["cannot change `a` because it is borrowed"],
    );
}

#[test]
fn reverse_needs_mut() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    a := [1, 2, 3]; a.reverse();
    return 0;
}
"#,
        &["cannot call `reverse` on `a` (it changes `this`) because `a` is not `mut`"],
    );
}

#[test]
fn swap_through_deref_needs_mut() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    l := own List::of([1, 2]); l.swap(0, 1);
    return 0;
}
"#,
        &["cannot call `swap` on `l` (it changes `this`) because `l` is not `mut`"],
    );
}

#[test]
fn part_of_a_local_returned() {
    check_err(
        r#"
use std::heap::{List, String};
Option<i32[]> fn f() { a := [1, 2]; return a.get(0..<1); }
i32 fn main() { println("{0}", f()); return 0; }
"#,
        &["cannot return a borrow of the local variable `a`"],
    );
}

#[test]
fn first_of_a_local_returned() {
    check_err(
        r#"
use std::heap::{List, String};
Option<String> fn f() { a := own [own String::from("a")]; return a.first(); }
i32 fn main() { println("{0}", f()); return 0; }
"#,
        &["cannot return a borrow of the local variable `a`"],
    );
}

#[test]
fn own_methods_of_slices_only_in_std() {
    check_err(
        r#"
use std::heap::{List, String};
impl<T> T[] { pub usize fn n(this) { return this.len; } }
i32 fn main() { return 0; }
"#,
        &["a slice cannot get methods of its own: `impl<T> T[]` is not allowed", "impl<T> MyTrait for T[] { ... }"],
    );
}

#[test]
fn own_methods_of_string_only_in_std() {
    check_err(
        r#"
use std::heap::{List, String};
impl string { pub usize fn n(this) { return this.len(); } }
i32 fn main() { return 0; }
"#,
        &["`impl string` is not allowed", "impl MyTrait for string { ... }"],
    );
}

#[test]
fn impl_for_one_slice_and_for_all() {
    check_err(
        r#"
use std::heap::{List, String};
trait A { usize fn n(this); }
impl<T> A for T[] { usize fn n(this) { return this.len; } }
impl A for i32[] { usize fn n(this) { return 0; } }
i32 fn main() { return 0; }
"#,
        &["`i32[]` already has `impl A`"],
    );
}

#[test]
fn without_deref_no_slice_methods() {
    check_err(
        r#"
use std::heap::{List, String};
struct B { i32[3] a; }
impl Sliceable for B { type Item = i32; i32[] fn slice(this) { return this.a[0..$]; } }
i32 fn main() { b := own B { a = [1, 2, 3] }; println("{0}", b.first()); return 0; }
"#,
        &["`B` has no method `first`"],
    );
}

#[test]
fn contains_needs_equatable() {
    check_err(
        r#"
use std::heap::{List, String};
struct P { i32 n; }
i32 fn main() { a := [P { n = 1 }]; println("{0}", a.contains(P { n = 1 })); return 0; }
"#,
        &["`P` does not have the trait `Equatable`"],
    );
}

#[test]
fn len_of_a_list_is_a_method() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    l := own List::of([1, 2]); println("{0}", l.len);
    return 0;
}
"#,
        &["`len` is a method: write `len()`"],
    );
}

#[test]
fn std_trait_for_every_slice() {
    check_err(
        r#"
use std::heap::{List, String};
impl<T> Printable for T[] { void fn write(this, mut Writer out) { } }
i32 fn main() { return 0; }
"#,
        &["both the trait and the type come from the standard library"],
    );
}

#[test]
fn part_kept_after_the_block() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    mut Option<i32[]> o = None; { a := [1, 2]; o = a.get(0..<1); } println("{0}", o);
    return 0;
}
"#,
        &["`o` borrows `a`, which no longer exists"],
    );
}

#[test]
fn first_of_a_temporary() {
    check_err(
        r#"
use std::heap::{List, String};
i32 fn main() {
    s := (own List::of([own String::from("a")])).first(); println("{0}", s);
    return 0;
}
"#,
        &["this temporary value ends at the end of the statement"],
    );
}

#[test]
fn swap_outside_the_slice_stops() {
    let (ok, _, err) = flint(
        "run --interp",
        r#"
i32 fn main() {
    mut a := [1, 2];
    a.swap(0, 7);
    return 0;
}
"#,
    );
    assert!(!ok && err.contains("valid indexes are 0 to 1"), "{err}");
}

#[test]
fn parts_inside_lists_and_boxes() {
    let out = run_both(
        r#"
use std::heap::{List, Box, HashMap, String};
struct G { List<List<i32>> rows; i32[3][2] grid; }
impl G {
    void fn flip(mut this) { this.rows[0].swap(0, 1); this.rows[1].reverse(); this.grid[1].reverse(); this.grid.reverse(); }
    Option<i32> fn at(this, usize r, usize c) { return this.rows.get(r).unwrap().get(c); }
    i32[] fn row(this, usize r) { return this.grid[r]; }
}
i32 fn main() {
    mut rows := own List<List<i32>>::new();
    rows.push(own List::of([1, 2])); rows.push(own List::of([3, 4, 5]));
    mut g := own G { rows = own rows, grid = [[1, 2], [3, 4], [5, 6]] };
    g.flip();
    println("{0} {1} {2} {3}", g.rows, g.grid, g.at(1, 0), g.row(0).last());
    mut l := own List<i32[2]>::new(); l.push([1, 2]); l.push([3, 4]); l[1].reverse(); l.reverse();
    println("{0} {1}", l, l.first().unwrap().contains(4));
    mut m := own HashMap<String, List<i32>>::new();
    m.insert(own String::from("a"), own List::of([1, 2, 3]));
    match (m.getMut("a")) { Some(v) => { v.reverse(); v.push(0); } None => {} }
    println("{0} {1}", m["a"].first(), m["a"].get(1..<3));
    println("{0}", m["a"][1..].first());
    text := "a,b".bytes();
    println("{0} {1} {2}", text.first(), text.contains(b','), text.indexOf(b'b'));
    mut b := own Box::new([[1, 2], [3, 4], [5, 3]]);
    b[0].reverse();
    println("{0} {1}", b.len, b[0]);
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"[[2, 1], [5, 4, 3]] [[5, 6], [4, 3], [1, 2]] Some(5) Some(6)
[[4, 3], [1, 2]] true
Some(3) Some([2, 1])
Some(2)
Some(97) true Some(2)
3 [2, 1]
"#
    );
}

#[test]
fn mut_slice_parameters() {
    let out = run_both(
        r#"
use std::heap::{List};
void fn go(mut i32[] a) {
    a.swap(0, 1);
    match (a.lastMut()) { Some(x) => { println("{0}", *x); } None => {} }
    a[1..$].reverse();
}
i32 fn main() {
    mut l := own List::of([1, 2, 3, 4]);
    go(mut l);
    println("{0}", l);
    go(mut l[1..$]);
    println("{0}", l);
    mut a := [5, 6, 7];
    go(mut a);
    println("{0}", a);
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"4
[2, 4, 3, 1]
1
[2, 3, 1, 4]
7
[6, 7, 5]
"#
    );
}

#[test]
fn generic_traits_for_every_slice() {
    let out = run_both(
        r#"
use std::heap::{List};
trait Tot<K> { usize fn tot(this, K k); }
impl<T> Tot<i32> for T[] { usize fn tot(this, i32 k) { return this.len; } }
impl<T> Tot<string> for T[] { usize fn tot(this, string k) { return k.len(); } }
usize fn g<S>(S[] a) { return a.tot(1) + a.tot("abc"); }
Option<T[]> fn mid<T>(T[] a) { return a.get(1..<a.len); }
i32 fn main() {
    a := [1, 2, 3];
    println("{0} {1} {2}", a.tot(1), a.tot("four"), g(a));
    println("{0} {1}", mid(a), mid(own List::of(["x", "y"])));
    println("{0}", mid(a).unwrap().len);
    return 0;
}
"#,
    );
    assert_eq!(
        out,
        r#"3 4 6
Some([2, 3]) Some([y])
2
"#
    );
}

/// Array and tuple literals lent to a call are cleaned up once, at the end of the statement.
#[test]
fn temporary_arrays_and_tuples_are_cleaned_up() {
    let src = r#"
use std::heap::{List, String};
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.n); } }
usize fn count(String[] a) { return a.len; }
usize fn text((String, i32) a) { return a.0.len(); }
usize fn read(D[] a) { return a.len; }
usize fn keep(own D[2] a) { return a.len; }
usize fn words(string[] a) { return a.len; }
i32 fn main() {
    l := own List::of([own String::from("a"), own String::from("bc")]);
    println("{0}", l);
    println("{0}", count([own String::from("arr")]));
    println("{0}", text((own String::from("tup"), 1)));
    println("{0}", (own String::from("t"), 1).0);
    println("{0}", [own String::from("x"), own String::from("y")].last());
    println("{0}", [own String::from("x")] == [own String::from("x")]);
    println("{0}", (own String::from("x"), 1) == (own String::from("z"), 1));
    s := own String::from("kept");
    println("{0}", words([s, "lit"]));
    println("{0}", s);
    foreach (w in [own String::from("p"), own String::from("q")]) { println("{0}", w); }
    println("{0}", read([D { n = 1 }, D { n = 2 }]));
    println("{0}", keep(own [D { n = 3 }, D { n = 4 }]));
    kept := own [own String::from("m")].copy();
    println("{0}", kept);
    foreach (i in 0..<2) { println("{0}", List::of([own i.toString()]).len()); }
    return 0;
}
"#;
    assert_eq!(
        run_both(src),
        r#"[a, bc]
1
3
t
Some(y)
true
false
2
kept
p
q
2
drop 1
drop 2
drop 3
drop 4
2
[m]
1
1
"#
    );
    let (_, _, err) = flint("run --interp", src);
    assert!(!err.contains("memory leak"), "{err}");
}
