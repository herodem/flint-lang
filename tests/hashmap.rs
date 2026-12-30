//! Tests of `std::hash`, `HashMap`/`HashSet`, `Option` borrows, `List` methods and blanket impls (`impl<T> Trait for T`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_hash_test_{}_{n}.fl", std::process::id()));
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

/// `DefaultHasher` is SipHash-1-3 with the keys 0, 0: the same numbers as Rust's `DefaultHasher::new()`.
#[test]
fn default_hasher_matches_rust() {
    let out = run_both(r#"
use std::hash::{Hash, Hasher, DefaultHasher};
u64 fn h<T>(T v) where T : Hash {
    mut s := own DefaultHasher::new();
    v.hash(mut s);
    return s.finish();
}
void fn main() {
    mut s := own DefaultHasher::new();
    println("{0}", s.finish());
    s.write("hello".bytes());
    println("{0}", s.finish());
    println("{0}", h(1));
    println("{0}", h("abc"));
    println("{0}", h('x'));
    i32[3] a = [1, 2, 3];
    println("{0}", h(a));

}
"#);
    assert_eq!(out, "15130871412783076140\n16350172494705860510\n1742378985846435984\n17224545590736200989\n1831594888791778237\n13585085576907263210\n");
}

/// A method without `own` returning `Option<T>` lends the value inside (Rust's `Option<&T>`).
#[test]
fn option_keeps_a_borrow() {
    let out = run_both(r#"
use std::heap::List;
struct P { String name; i32 age; }
struct Bag { List<P> items; }
impl Bag {
    Option<P> fn find(this, string n) {
        s := this.items.slice();
        foreach (i in 0..<s.len) {
            if (s[i].name == n) { return Some(s[i]); }
        }
        return None;
    }
    mut Option<P> fn findMut(mut this, string n) {
        foreach (i in 0..<this.items.len()) {
            if (this.items[i].name == n) { return Some(mut this.items[i]); }
        }
        return None;
    }
}
void fn main() {
    mut b := own Bag { items = own List::new() };
    b.items.push(own P { name = own String::from("Ann"), age = 30 });
    b.items.push(own P { name = own String::from("Bob"), age = 40 });
    match (b.find("Bob")) {
        Some(p) => { println("{0}", p.age); }
        None => { println("none"); }
    }
    println("{0}", b.find("X").isNone());
    x := b.find("Ann");
    println("{0}", x.unwrap().age);
    match (b.findMut("Ann")) {
        Some(p) => { p.age += 1; }
        None => {}
    }
    println("{0}", b.find("Ann").unwrap().age);
}
"#);
    assert_eq!(out, "40\ntrue\n30\n31\n");
}

/// A kept borrow follows the borrow rules: no borrow of a local returned, no change while borrowed.
#[test]
fn option_borrow_rules() {
    check_err(r#"
use std::heap::List;
struct P { String name; i32 age; }
struct Bag { List<P> items; }
impl Bag {
    Option<P> fn find(this, string n) {
        s := this.items.slice();
        foreach (i in 0..<s.len) {
            if (s[i].name == n) { return Some(s[i]); }
        }
        return None;
    }
    mut Option<P> fn findMut(mut this, string n) {
        foreach (i in 0..<this.items.len()) {
            if (this.items[i].name == n) { return Some(mut this.items[i]); }
        }
        return None;
    }
}
Option<P> fn bad(P p) {
    P q = own P { name = own String::from("x"), age = 1 };
    return Some(q);
}
void fn main() {
    mut b := own Bag { items = own List::new() };
    b.items.push(own P { name = own String::from("Ann"), age = 30 });
    x := b.find("Ann");
    b.items.push(own P { name = own String::from("Bob"), age = 40 });
    println("{0}", x.unwrap().age);
}
"#, &["cannot return a borrow of the local variable `q`", "return a new value instead (`own ", "cannot lend `b` for changing because it is borrowed"]);
}

/// `List` gets `get`, `getMut`, `first`, `last`, `swap`, `swapRemove`, `truncate`, `reverse`.
#[test]
fn list_get_first_last_swap() {
    let out = run_both(r#"
use std::heap::List;
struct P { String name; i32 age; }
void fn main() {
    mut l := own List<P>::new();
    l.push(own P { name = own String::from("Ann"), age = 30 });
    l.push(own P { name = own String::from("Bob"), age = 40 });
    l.push(own P { name = own String::from("Cyd"), age = 50 });
    println("{0}", l.get(1).unwrap().name);
    println("{0}", l.get(5).isNone());
    println("{0}", l.first().unwrap().name);
    println("{0}", l.last().unwrap().name);
    match (l.getMut(0)) { Some(p) => { p.age = 31; } None => {} }
    match (l.lastMut()) { Some(p) => { p.age += 5; } None => {} }
    println("{0}", l[0].age);
    println("{0}", l[2].age);
    l.reverse();
    println("{0}", l[0].name);
    r := own l.swapRemove(0);
    println("{0}", r.name);
    println("{0}", l[0].name);
    l.swap(0, 1);
    println("{0}", l[0].name);
    l.truncate(1);
    println("{0}", l.len());
    mut n := own List<i32>::of([1, 2, 3]);
    println("{0}", n.get(1).unwrap() + 10);
    mut List<i32> e = own List<i32>::new();
    println("{0}", e.last().isNone());
}
"#);
    assert_eq!(out, "Bob\ntrue\nAnn\nCyd\n31\n55\nCyd\nCyd\nAnn\nBob\n1\n12\ntrue\n");
}

/// `HashMap`: insert, get, index, remove, many keys, iteration, `getMut`.
#[test]
fn hash_map_basics() {
    let out = run_both(r#"
use std::heap::{HashMap, List};
void fn main() {
    mut m := own HashMap<i32, String>::new();
    println("{0}", m.insert(1, own String::from("one")).isNone());
    m.insert(2, own String::from("two"));
    m.insert(3, own String::from("three"));
    println("{0}", m.len());
    println("{0}", m.get(2).unwrap());
    println("{0}", m.get(9).isNone());
    old := own m.insert(2, own String::from("dva"));
    println("{0}", old.unwrap());
    println("{0}", m[2]);
    println("{0}", m.containsKey(3));
    println("{0}", m.remove(1).unwrap());
    println("{0}", m.containsKey(1));
    println("{0}", m.len());
    mut i := 0;
    while (i < 100) { m.insert(i + 10, own i.toString()); i += 1; }
    println("{0}", m.len());
    println("{0}", m[57]);
    i = 0;
    while (i < 100) { m.remove(i + 10); i += 2; }
    println("{0}", m.len());
    println("{0}", m[57]);
    println("{0}", m.get(58).isNone());
    foreach (e in m) { if (e.key() < 14) { println("{0}", e.value); } }
    mut c := own HashMap<i32, i32>::new();
    mut n := c.get(5).or(0);
    c.insert(5, n + 1);
    n = c.get(5).or(0);
    c.insert(5, n + 1);
    println("{0}", c[5]);
    match (m.getMut(3)) { Some(s) => { s.append("!"); } None => {} }
    println("{0}", m[3]);
}
"#);
    assert_eq!(out, "true\n3\ntwo\ntrue\ntwo\ndva\ntrue\none\nfalse\n2\n102\n47\n52\n47\ntrue\nthree\ndva\n1\n3\n2\nthree!\n");
}

/// `map.get("Bob")` on `String` keys through `Borrow<string>` (like Rust).
#[test]
fn hash_map_string_keys_by_text() {
    let out = run_both(r#"
use std::heap::HashMap;
void fn main() {
    mut ages := own HashMap<String, i32>::new();
    ages.insert(own String::from("Bob"), 31);
    ages.insert(own String::from("Ann"), 27);
    println("{0}", ages.get("Bob").or(0));
    println("{0}", ages.containsKey("Ann"));
    key := own String::from("Ann");
    println("{0}", ages.get(key).or(0));
    println("{0}", ages.containsKey("Cyd"));
    match (ages.getMut("Bob")) { Some(v) => { println("{0}", *v); } None => {} }
    println("{0}", ages.remove("Ann").or(0));
    println("{0}", ages.len());
    println("{0}", ages);
    mut n := own HashMap<i32, String>::new();
    n.insert(1, own String::from("x"));
    println("{0}", n.get(1).unwrap());
}
"#);
    assert_eq!(out, "31\ntrue\n27\nfalse\n31\n27\n1\n{Bob: 31}\nx\n");
}

/// `HashSet`: insert, contains, get, remove, take, `==`, printing.
#[test]
fn hash_set_basics() {
    let out = run_both(r#"
use std::heap::{HashMap, HashSet};
void fn main() {
    mut s := own HashSet<String>::new();
    println("{0}", s.insert(own String::from("a")));
    println("{0}", s.insert(own String::from("b")));
    println("{0}", s.insert(own String::from("a")));
    println("{0}", s.len());
    println("{0}", s.contains("a"));
    println("{0}", s.contains("z"));
    println("{0}", s.get("b").unwrap());
    println("{0}", s);
    println("{0}", s.remove("a"));
    println("{0}", s.remove("a"));
    println("{0}", s);
    mut n := own HashSet<i32>::new();
    mut i := 0;
    while (i < 1000) { n.insert(i * 7 % 500); i += 1; }
    println("{0}", n.len());
    i = 0;
    while (i < 500) { n.remove(i); i += 3; }
    println("{0}", n.len());
    mut sum := 0;
    foreach (x in n) { sum += x; }
    println("{0}", sum);
    mut m := own HashSet<i32>::new();
    i = 0;
    while (i < 500) { if (i % 3 != 0) { m.insert(i); } i += 1; }
    println("{0}", m == n);
    m.insert(1000);
    println("{0}", m == n);
    t := n.take(1);
    println("{0}", t.unwrap());
    mut a := own HashMap<char, i32>::new();
    foreach (c in "hello world".bytes()) { cc := (char)c; v := a.get(cc).or(0); a.insert(cc, v + 1); }
    println("{0}", a['l']);
    println("{0}", a['o']);
    mut b := own HashMap<char, i32>::new();
    foreach (c in "dlrow olleh".bytes()) { cc := (char)c; v := b.get(cc).or(0); b.insert(cc, v + 1); }
    println("{0}", a == b);
    mut e := own HashSet<i32>::new();
    println("{0}", e);
    println("{0}", e.isEmpty());
}
"#);
    assert_eq!(out, "true\ntrue\nfalse\n2\ntrue\nfalse\nb\n{a, b}\ntrue\nfalse\n{b}\n500\n333\n83167\ntrue\nfalse\n1\n3\n2\ntrue\n{}\ntrue\n");
}

/// `impl<T> Trait for T` gives the trait to every type (Rust's blanket impls).
#[test]
fn blanket_impl_for_every_type() {
    let out = run_both(r#"
trait Borrow2<B> { B fn look(this); }
impl<T> Borrow2<T> for T { T fn look(this) { return this; } }
impl Borrow2<string> for String { string fn look(this) { return this.asStr(); } }
bool fn same<K, Q>(K k, Q q) where K : Borrow2<Q> where Q : Equatable {
    return k.look() == q;
}
struct P { i32 x; }
impl Equatable for P { bool fn equals(this, P o) { return this.x == o.x; } }
void fn main() {
    s := own String::from("ab");
    println("{0}", same(s, "ab"));
    println("{0}", same(5, 5));
    println("{0}", same(s, s));
    p := own P { x = 1 };
    println("{0}", same(p, p));
    println("{0}", p.look().x);
    println("{0}", s.look() == "ab");
}
"#);
    assert_eq!(out, "true\ntrue\ntrue\ntrue\n1\ntrue\n");
}

/// In generic code `K : Borrow2<Q>` picks the impl by the type of `Q`; a blanket impl with a `where`.
#[test]
fn blanket_impl_picks_the_impl_by_trait_args() {
    let out = run_both(r#"
trait Borrow2<B> { B fn look(this); }
impl<T> Borrow2<T> for T { T fn look(this) { return this; } }
struct Name { String text; }
impl Borrow2<string> for Name { string fn look(this) { return this.text.asStr(); } }
impl Equatable for Name { bool fn equals(this, Name o) { return this.text == o.text; } }
bool fn same<K, Q>(K k, Q q) where K : Borrow2<Q> where Q : Equatable {
    return k.look() == q;
}
bool fn twice<K, Q>(K k, Q q) where K : Borrow2<Q> where Q : Equatable {
    return same(k, q);
}
trait Describe { void fn describe(this); }
impl<T> Describe for T where T : Printable { void fn describe(this) { println("value: {0}", this); } }
void fn main() {
    n := own Name { text = own String::from("ab") };
    m := own Name { text = own String::from("ab") };
    println("{0}", same(n, "ab"));
    println("{0}", same(n, m));
    println("{0}", twice(n, "ab"));
    println("{0}", twice(n, m));
    println("{0}", twice(n, "x"));
    5.describe();
    "hi".describe();
    x := 2.5;
    x.describe();
}
"#);
    assert_eq!(out, "true\ntrue\ntrue\ntrue\nfalse\nvalue: 5\nvalue: hi\nvalue: 2.5\n");
}

/// No heap memory is left after maps and sets are used.
#[test]
fn maps_free_their_memory() {
    let (ok, _, err) = flint("run --interp --heap-stats", r#"
use std::heap::{HashMap, HashSet};
void fn main() {
    mut s := own HashSet<String>::new();
    println("{0}", s.insert(own String::from("a")));
    println("{0}", s.insert(own String::from("b")));
    println("{0}", s.insert(own String::from("a")));
    println("{0}", s.len());
    println("{0}", s.contains("a"));
    println("{0}", s.contains("z"));
    println("{0}", s.get("b").unwrap());
    println("{0}", s);
    println("{0}", s.remove("a"));
    println("{0}", s.remove("a"));
    println("{0}", s);
    mut n := own HashSet<i32>::new();
    mut i := 0;
    while (i < 1000) { n.insert(i * 7 % 500); i += 1; }
    println("{0}", n.len());
    i = 0;
    while (i < 500) { n.remove(i); i += 3; }
    println("{0}", n.len());
    mut sum := 0;
    foreach (x in n) { sum += x; }
    println("{0}", sum);
    mut m := own HashSet<i32>::new();
    i = 0;
    while (i < 500) { if (i % 3 != 0) { m.insert(i); } i += 1; }
    println("{0}", m == n);
    m.insert(1000);
    println("{0}", m == n);
    t := n.take(1);
    println("{0}", t.unwrap());
    mut a := own HashMap<char, i32>::new();
    foreach (c in "hello world".bytes()) { cc := (char)c; v := a.get(cc).or(0); a.insert(cc, v + 1); }
    println("{0}", a['l']);
    println("{0}", a['o']);
    mut b := own HashMap<char, i32>::new();
    foreach (c in "dlrow olleh".bytes()) { cc := (char)c; v := b.get(cc).or(0); b.insert(cc, v + 1); }
    println("{0}", a == b);
    mut e := own HashSet<i32>::new();
    println("{0}", e);
    println("{0}", e.isEmpty());
}
"#);
    assert!(ok, "{err}");
    assert!(!err.contains("leak"), "{err}");
}

/// `get` needs `K : Borrow<Q>`: an `i32` cannot look up a `String` key.
#[test]
fn map_key_must_borrow_as_argument() {
    check_err(
        r#"
use std::heap::HashMap;
void fn main() {
    mut ages := own HashMap<String, i32>::new();
    println("{0}", ages.get(5).or(0));
}
"#,
        &["`get` needs `String : Borrow<i32>` here"],
    );
}

/// `impl<T> T { ... }` would give methods to every type: only a trait can.
#[test]
fn blanket_impl_needs_a_trait() {
    check_err("impl<T> T { void fn hi(this) {} }\nvoid fn main() {}", &["only a trait can be given this way"]);
    // A second blanket impl with a method of the same name (`std::core` has `Borrow`'s `borrow[T]`).
    // `HashMap` calls the one of its bound `K : Borrow<Q>`.
    let out = run_both(r#"
use std::heap::{HashMap, String};
trait Look<B> { B fn borrow(this); }
impl<T> Look<T> for T where T : Copy { T fn borrow(this) { return this; } }
void fn main() { mut m := own HashMap<i32, i32>::new(); m.insert(1, 2); println("{0}", m.get(1).unwrap()); println("{0}", (5 as Look).borrow()); }
"#);
    assert_eq!(out, "2\n5\n");
}

/// A method may require a trait of a parameter of its `impl` (`where K : Borrow<Q>`), checked at the call.
#[test]
fn method_where_on_impl_parameter() {
    let out = run_both(
        r#"
struct Box2<T> { T v; }
impl<T> Box2<T> {
    bool fn same<Q>(this, Q q) where T : Borrow<Q> where Q : Equatable {
        return this.v.borrow() == q;
    }
}
void fn main() {
    b := own Box2<String> { v = own String::from("a") };
    println("{0}", b.same("a"));
    println("{0}", b.same("b"));
    c := own Box2<i32> { v = 4 };
    println("{0}", c.same(4));
}
"#,
    );
    assert_eq!(out, "true\nfalse\ntrue\n");
    check_err(
        r#"
struct Box2<T> { T v; }
impl<T> Box2<T> {
    bool fn same<Q>(this, Q q) where T : Borrow<Q> where Q : Equatable { return this.v.borrow() == q; }
}
void fn main() { c := own Box2<i32> { v = 4 }; println("{0}", c.same("x")); }
"#,
        &["`same` needs `i32 : Borrow<string>` here"],
    );
}

/// `impl<K, V, Q> Index<Q> for HashMap<K, V>`: a parameter of the impl only in the
/// trait's arguments (like Rust), so `ages["Bob"]` works with `String` keys and
/// `m[5]` takes `u64` from `K : Borrow<Q>`.
#[test]
fn index_by_borrowed_key() {
    let out = run_both(r#"
use std::heap::HashMap;
void fn main() {
    mut ages := own HashMap<String, i32>::new();
    ages.insert(own String::from("Bob"), 31);
    println("{0}", ages["Bob"]);
    k := own String::from("Bob");
    println("{0}", ages[k]);
    mut m := own HashMap<u64, String>::new();
    m.insert(5, own String::from("five"));
    println("{0}", m[5]);
    u64 x = 5;
    println("{0}", m[x]);
}
"#);
    assert_eq!(out, "31\n31\nfive\nfive\n");
    let out = run_both(r#"
struct Bag { i32 x; }
impl<Q> Index<Q> for Bag where Q : Printable { type Output = i32; i32 fn index(this, Q k) { return this.x; } }
struct Two<T> { T v; }
impl<T, U> Index<U> for Two<T> where U : Printable { type Output = T; T fn index(this, U k) { println("{0}", k); return this.v; } }
void fn main() { b := own Bag { x = 3 }; println("{0}", b["q"]); t := own Two<i32> { v = 7 }; println("{0}", t["a"]); println("{0}", t[2.5]); }
"#);
    assert_eq!(out, "3\na\n7\n2.5\n7\n");
    check_err(
        r#"
use std::heap::HashMap;
void fn main() { mut ages := own HashMap<String, i32>::new(); println("{0}", ages[5]); }
"#,
        &["`x[key]` needs `String : Borrow<i32>` here"],
    );
    check_err(
        r#"
struct Bag { i32 x; }
impl<Q> Index<Q> for Bag where Q : Printable { type Output = i32; i32 fn index(this, Q k) { return this.x; } }
impl Index<i32> for Bag { type Output = i32; i32 fn index(this, i32 k) { return 1; } }
void fn main() {}
"#,
        &["already has an `impl` of `Index` that may fit the same arguments"],
    );
    check_err(
        "struct Bag { i32 x; }\ntrait Show { void fn show(this); }\nimpl<Q> Show for Bag { void fn show(this) {} }\nvoid fn main() {}",
        &["`Bag` has no type parameters, so this `impl` cannot have any"],
    );
}

#[test]
fn entry_api() {
    let out = run_both(r#"use std::heap::{HashMap, Entry};
struct Stat { i32 n; }
void fn inc(mut i32 v) { v += 1; }
own Stat fn zero() { return Stat { n = 0 }; }
void fn main() {
    mut counts := own HashMap<String, i32>::new();
    words := ["a", "b", "a", "c", "a"];
    foreach (w in words) {
        counts.entry(own String::from(w)).andModify(inc).orInsert(1);
    }
    println("{0} {1} {2}", counts["a"], counts["b"], counts.len());
    mut stats := own HashMap<String, Stat>::new();
    foreach (w in words) {
        s := mut stats.entry(own String::from(w)).orInsertWith(zero);
        s.n += 10;
    }
    println("{0} {1}", stats["a"].n, stats["c"].n);
    match (stats.entry(own String::from("b"))) {
        Entry::Occupied(o) => { println("has {0} {1}", o.key(), o.get().n); mut x := own o; old := own x.insert(own Stat { n = 99 }); println("{0}", old.n); }
        Entry::Vacant(v) => { println("no"); }
    }
    match (own stats.entry(own String::from("c"))) {
        Entry::Occupied(o) => { r := own o.remove(); println("removed {0}", r.n); }
        Entry::Vacant(v) => {}
    }
    match (own stats.entry(own String::from("z"))) {
        Entry::Occupied(o) => {}
        Entry::Vacant(v) => { println("vacant {0}", v.key()); x := mut v.insert(own Stat { n = 7 }); x.n += 1; }
    }
    println("{0} {1} {2}", stats["b"].n, stats.len(), stats["z"].n);
}
"#);
    assert_eq!(out, "3 1 3\n30 10\nhas b 10\n10\nremoved 10\nvacant z\n99 3 8\n");
}

#[test]
fn default_trait() {
    let out = run_both(r#"own T fn make<T>() where T : Default { return T::default(); }
void fn main() {
    println("{0} {1} {2} [{3}]", make<i32>(), make<f64>(), make<bool>(), make<string>());
    a := make<u8[3]>();
    println("{0}", a[2]);
}
"#);
    assert_eq!(out, "0 0 false []\n0\n");
    let out = run_both(r#"struct Pair<T> { T a; T b; }
impl<T> Default for Pair<T> where T : Default {
    own Pair<T> fn default() { return Pair<T> { a = own T::default(), b = own T::default() }; }
}
own T fn make<T>() where T : Default { return T::default(); }
void fn main() {
    p := own make<Pair<i32>>();
    q := own make<Pair<Pair<u8>>>();
    r := own Pair<f64>::default();
    println("{0} {1} {2}", p.a, q.b.a, r.b);
}
"#);
    assert_eq!(out, "0 0 0\n");
}

#[test]
fn default_for_heap_types_and_or_default() {
    let out = run_both(r#"use std::heap::{HashMap, HashSet, List, String, Box};
struct Point { i32 x; i32 y; }
impl Default for Point { own Point fn default() { return Point { x = 1, y = 2 }; } }
struct Stats { List<i32> seen; String name; }
impl Default for Stats { own Stats fn default() { return Stats { seen = own List<i32>::default(), name = own String::default() }; } }
own T fn make<T>() where T : Default { return T::default(); }
void fn main() {
    s := own make<String>();
    println("[{0}] {1}", s, s.len());
    l := own make<List<i32>>();
    println("{0}", l.len());
    m := own make<HashMap<String, i32>>();
    println("{0}", m.len());
    h := own make<HashSet<u8>>();
    println("{0}", h.len());
    b := own make<Box<Point>>();
    println("{0}", b.y);
    p := own Point::default();
    println("{0}", p.x);
    mut counts := own HashMap<String, i32>::new();
    mut stats := own HashMap<string, Stats>::new();
    words := ["a", "b", "a"];
    foreach (w in words) {
        counts.entry(own String::from(w)).orDefault();
        st := mut stats.entry(w).orDefault();
        st.seen.push(1);
    }

    println("{0} {1} {2}", counts["a"], stats["a"].seen.len(), stats.len());
}
"#);
    assert_eq!(out, "[] 0\n0\n0\n0\n2\n1\n0 2 2\n");
}

/// An enum as a key, found again (`equals` of the enum through the blanket
/// `Borrow`), and a function of the enum as the argument.
#[test]
fn enum_keys() {
    let out = run_both(
        r#"
use std::heap::HashMap;
use std::hash::{Hash, Hasher};
copy enum Key { Id(i32), Any }
impl Key { Result<Key, string> fn read(i32 n) { return n > 0 ? Ok(Key::Id(n)) : Ok(Key::Any); } }
impl Equatable for Key {
    bool fn equals(this, Key other) {
        match (this) {
            Id(a) => { match (other) { Id(b) => { return a == b; } Any => { return false; } } }
            Any => { match (other) { Id(_) => { return false; } Any => { return true; } } }
        }
    }
}
impl Hash for Key {
    void fn hash<H>(this, mut H state) where H : Hasher {
        match (this) { Id(a) => { a.hash(mut state); } Any => { state.writeU8(0); } }
    }
}
void fn main() {
    mut m := own HashMap<Key, i32>::new();
    m.insert(Key::Id(1), 10);
    m.insert(Key::Any, 20);
    println("{0}", m.insert(Key::Id(1), 11));
    println("{0} {1}", m.len(), m.get(Key::read(1).unwrap()));
    println("{0}", m.get(Key::read(0).unwrap()));
}
"#,
    );
    assert_eq!(out, "Some(10)\n2 Some(11)\nSome(20)\n");
}
