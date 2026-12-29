//! Tests of `std::json`, `match (mut x)`, `Index` on enums and borrows of a `static`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_stdjson_test_{}_{n}.fl", std::process::id()));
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
/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

/// Reading, the `v["key"]` / `v[i]` indexers (`null` when missing), `as*` and writing.
#[test]
fn parse_index_and_write() {
    let out = run_both(r#"
use std::json;
use std::json::Value;
void fn main() {
    v := own json::parse("{\"name\": \"Bob\", \"age\": 42, \"neg\": -3, \"pi\": 3.5, \"tags\": [\"a\", \"b\\n\\u00e9\\ud83d\\ude00\"], \"ok\": true, \"n\": null}").unwrap();
    println("{0}", v["name"].asStr().or("?"));
    println("{0}", v["tags"][1]);
    println("{0}", v["missing"].isNull());
    println("{0}", v["age"].asI64().or(0) + 1);
    println("{0}", v);
    println("{0}", v.toStringPretty());
}
"#);
    assert_eq!(out, "Bob\n\"b\\né😀\"\ntrue\n43\n{\"name\":\"Bob\",\"age\":42,\"neg\":-3,\"pi\":3.5,\"tags\":[\"a\",\"b\\né😀\"],\"ok\":true,\"n\":null}\n{\n  \"name\": \"Bob\",\n  \"age\": 42,\n  \"neg\": -3,\n  \"pi\": 3.5,\n  \"tags\": [\n    \"a\",\n    \"b\\né😀\"\n  ],\n  \"ok\": true,\n  \"n\": null\n}\n");
}

/// Numbers like serde_json, errors with line and column, building values, `==`.
#[test]
fn numbers_errors_and_building() {
    let out = run_both(r#"
use std::json;
use std::json::{Value, Number};
use std::heap::{List, String, HashMap};
void fn show(string text) {
    match (json::parse(text)) {
        Ok(v) => { println("ok {0}", v); }
        Err(e) => { println("err {0} | {1} {2}:{3}", e, e.message(), e.line(), e.column()); }
    }
}
void fn main() {
    show("[1, 2.0, -0, 1e2, 1.5E-3, 18446744073709551615, 18446744073709551616, -9223372036854775808, -9223372036854775809]");
    show("  \"\\u0001\\t\\\"\\/\" ");
    show("[1,]");
    show("{\"a\" 1}");
    show("[1, 2\n, tru]");
    show("01");
    show("1e400");
    show("\"abc");
    show("[1] x");
    show("");
    show("{\"a\":{\"b\":[{}, [], null]}}");
    show("\"\\ud800\"");
    mut items := own List<Value>::new();
    items.push(own Value::int(-5));
    items.push(own Value::float(2.0));
    items.push(own Value::text("x\ty"));
    items.push(own Value::float(0.0/0.0));
    mut m := own HashMap<String, Value>::new();
    m.insert(own String::from("list"), own Value::Array(own items));
    m.insert(own String::from("yes"), own Value::Bool(true));
    v := own Value::Object(own m);
    println("{0}", v);
    w := own json::parse("{\"yes\": true, \"list\": [-5, 2.0, \"x\\ty\", null]}").unwrap();
    println("{0}", v == w);
    println("{0}", v["list"][0].asI64().or(0));
    println("{0}", v["list"][1].asF64().or(0.0));
    println("{0}", v["list"][1].asI64().isNone());
    println("{0}", v["list"].asArray().unwrap().len());
    println("{0}", v.get("nope").isNone());
    t := own v.toString();
    println("{0}", t.len());
    deep := own String::new();
}
"#);
    let want = "ok [1,2.0,0,100.0,0.0015,18446744073709551615,1.8446744073709552e19,-9223372036854775808,-9.223372036854776e18]
ok \"\\u0001\\t\\\"/\"
err trailing comma at line 1 column 4 | trailing comma 1:4
err expected `:` at line 1 column 6 | expected `:` 1:6
err expected ident at line 2 column 6 | expected ident 2:6
err invalid number at line 1 column 2 | invalid number 1:2
err number out of range at line 1 column 1 | number out of range 1:1
err EOF while parsing a string at line 1 column 5 | EOF while parsing a string 1:5
err trailing characters at line 1 column 5 | trailing characters 1:5
err EOF while parsing a value at line 1 column 1 | EOF while parsing a value 1:1
ok {\"a\":{\"b\":[{},[],null]}}
err lone leading surrogate in hex escape at line 1 column 8 | lone leading surrogate in hex escape 1:8
{\"list\":[-5,2.0,\"x\\ty\",null],\"yes\":true}
true
-5
2
true
4
true
40
";
    assert_eq!(out, want);
}

/// Changing a value: `push`, `insert`, `getMut`, `v["k"] = ...` (a missing key gets `null`, `null` becomes an object).
#[test]
fn changing_values() {
    let out = run_both(r#"
use std::json;
use std::json::Value;
void fn main() {
    mut v := own json::parse("{\"a\": [1, 2], \"n\": null}").unwrap();
    v["a"].push(own Value::int(3));
    v["b"] = own Value::text("new");
    v["n"]["x"] = own Value::float(1.5);
    v["a"][0] = own Value::Bool(false);
    old := own v.insert("c", own Value::array());
    println("{0}", old.isNone());
    match (v.getMut("c")) { Some(c) => { c.push(Value::Null); } None => {} }
    println("{0}", v);
    println("{0}", v["b"]);
    r := own v.remove("a");
    println("{0}", r.unwrap());
    println("{0}", v.toStringPretty());
}
"#);
    assert_eq!(out, "true\n{\"a\":[false,2,3],\"n\":{\"x\":1.5},\"b\":\"new\",\"c\":[null]}\n\"new\"\n[false,2,3]\n{\n  \"c\": [\n    null\n  ],\n  \"n\": {\n    \"x\": 1.5\n  },\n  \"b\": \"new\"\n}\n");
}

/// `match (mut x)` lends data that is not copied for changing.
#[test]
fn match_mut() {
    let out = run_both(r#"
use std::heap::{List, String};
struct P { i32 hp; }
enum E { A(List<i32>), B(i32, String), C { P p, i32 n }, D }
impl E {
    void fn grow(mut this) {
        match (mut this) {
            A(l) => { l.push(1); }
            B(n, s) => { s.append("!"); }
            C { p, n } => { p.hp += 10; }
            D => {}
        }
    }
}
void fn show(E e) {
    match (e) {
        A(l) => { println("A {0}", l.len()); }
        B(n, s) => { println("B {0} {1}", n, s); }
        C { p, n } => { println("C {0} {1}", p.hp, n); }
        D => { println("D"); }
    }
}
void fn main() {
    mut a := own E::A(own List<i32>::new());
    mut b := own E::B(3, own String::from("hi"));
    mut c := own E::C { p = P { hp = 1 }, n = 2 };
    a.grow(); a.grow(); b.grow(); c.grow();
    show(a); show(b); show(c);
    mut o := own Some(own String::from("x"));
    match (mut o) { Some(s) => { s.append("y"); } None => {} }
    println("{0}", o);
}
"#);
    assert_eq!(out, "A 2\nB 3 hi!\nC 11 2\nSome(xy)\n");
    let out = run_both(r#"
use std::heap::List;
enum E { A(List<i32>), B }
impl E {
    mut Option<List<i32>> fn lm(mut this) { match (mut this) { A(l) => { return Some(mut l); } _ => { return None; } } }
    Option<&mut i32> fn first(mut this) { match (mut this) { A(l) => { return l.getMut(0); } _ => { return None; } } }
}
struct S { List<i32> l; }
impl S { Option<&mut i32> fn first(mut this) { x := mut this.l; return x.getMut(0); } }
void fn main() {
    mut e := own E::A(own List<i32>::new());
    match (e.lm()) { Some(l) => { l.push(4); } None => {} }
    println("{0}", e);
}
"#);
    assert_eq!(out, "A([4])\n");
}

#[test]
fn match_mut_errors() {
    check_err(r#"
use std::heap::{List, String};
enum E { A(List<i32>), B(i32, String) }
void fn main() {
    mut a := own E::A(own List<i32>::new());
    match (mut a) { B(n, s) => { n = 5; } _ => {} }
}
"#, &["cannot assign to `n`", "a number or `bool` inside an enum is never lent"]);
    check_err(r#"
use std::heap::List;
enum E { A(List<i32>), B }
void fn main() {
    mut a := own E::A(own List<i32>::new());
    match (a) { A(l) => { l.push(1); } _ => {} }
}
"#, &["read-only borrow", "write `match (mut ...)`"]);
    check_err(r#"
use std::heap::List;
enum E { A(List<i32>), B }
void fn main() {
    mut a := own E::A(own List<i32>::new());
    match (mut a) { A(l) => { println("{0}", a); l.push(1); } _ => {} }
}
"#, &["cannot use `a` because it is lent for changing"]);
    check_err(r#"
use std::heap::List;
enum E { A(List<i32>), B }
void fn f(E e) { match (mut e) { A(l) => { l.push(1); } _ => {} } }
void fn main() {}
"#, &["`e` is a read-only parameter"]);
}

/// `impl Index` on an enum, and a borrow of a `static` returned (Rust's `&'static`).
#[test]
fn index_on_enum_and_static_borrow() {
    let out = run_both(r#"
use std::heap::List;
enum E { A(List<E>), B }
static E NONE = E::B;
impl E { bool fn isB(this) { match (this) { B => { return true; } _ => { return false; } } } }
impl Index<usize> for E { type Output = E; E fn index(this, usize i) { match (this) { A(l) => { if (i < l.len()) { return l[i]; } } _ => {} } return NONE; } }
void fn main() {
    mut l := own List<E>::new();
    l.push(E::B);
    e := own E::A(own l);
    println("{0}", e[0].isB());
}
"#);
    assert_eq!(out, "true\n");
    let out = run_both(r#"
struct N { i32 v; }
static N W = N { v = 7 };
&'static N fn get() { return &W; }
void fn main() { println("{0}", get().v); }
"#);
    assert_eq!(out, "7\n");
    check_err(r#"
struct N { i32 v; }
static mut N W = N { v = 1 };
&'static N fn get() { unsafe { return &W; } }
void fn main() {}
"#, &["cannot take `&W`: `W` is a `static mut`"]);
}

/// `a := m.get(k).unwrap();` of a collection is a borrow (was a double free natively).
#[test]
fn unwrap_of_kept_borrow_into_local() {
    let out = run_both(r#"
use std::heap::List;
struct S { List<i32> l; }
impl S { Option<List<i32>> fn get(this) { return Some(this.l); } }
void fn main() {
    mut l := own List<i32>::new();
    l.push(1);
    s := own S { l = own l };
    a := s.get().unwrap();
    println("{0}", a.len());
}
"#);
    assert_eq!(out, "1\n");
}

#[test]
fn json_example_runs() {
    let src = std::fs::read_to_string(format!("{}/examples/json.fl", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let out = run_both(&src);
    assert!(out.starts_with("Bob\n43\ntrue\n{\"name\":\"Bob\",\"age\":42,\"tags\":[\"a\",\"b\"],\"city\":\"Brno\"}\n"), "{out}");
    assert!(out.ends_with("error: expected value at line 2 column 7\n{\"numbers\":[10,20,30],\"pi\":3.14}\n"), "{out}");
}

/// `ptr::read` / `ptr::write` and `mem::swap`, `replace`, `take` written over them; `Value::take()`.
#[test]
fn mem_swap_replace_take() {
    let out = run_both(r#"
use std::mem;
use std::heap::{String, List};
struct D { String s; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.s); } }
void fn main() {
    mut x := own D { s = own String::from("x") };
    mut y := own D { s = own String::from("y") };
    mem::swap(mut x, mut y);
    println("{0} {1}", x.s, y.s);
    old := own mem::replace(mut x, own D { s = own String::from("z") });
    println("old {0} now {1}", old.s, x.s);
    mut a := 1;
    mut b := 2;
    mem::swap(mut a, mut b);
    println("{0} {1}", a, b);
    mut l := own List<i32>::new();
    l.push(5);
    t := own mem::take(mut l);
    println("{0} {1}", t.len(), l.len());
    println("end");
}
"#);
    assert_eq!(out, "y x\nold y now z\n2 1\n1 0\nend\ndrop y\ndrop x\ndrop z\n");
    let out = run_both(r#"
use std::json;
use std::json::Value;
void fn main() {
    mut v := own json::parse("{\"a\": [1, 2], \"b\": \"x\"}").unwrap();
    t := own v["a"].take();
    println("{0} {1}", t, v);
    s := own v.take();
    println("{0} {1}", s, v);
}
"#);
    assert_eq!(out, "[1,2] {\"a\":null,\"b\":\"x\"}\n{\"a\":null,\"b\":\"x\"} null\n");
    check_err(r#"
use std::ptr;
void fn main() {
    mut a := 1;
    p := &raw mut a;
    b := ptr::read(p);
}
"#, &["only inside `unsafe { }`"]);
}

/// `toExpString()` like Rust's `{:e}`, and floats in JSON like serde_json.
#[test]
fn float_exponent() {
    let out = run_both(r#"
void fn main() {
    f64[9] xs = [18446744073709551616.0, 0.00000015, 1.0, 0.0, -2500.0, 123.456, 0.1, 1.0/0.0, -0.0];
    foreach (x in xs) {
        e := own x.toExpString();
        println("{0}", e);
    }
    f := (f32)0.1;
    e := own f.toExpString();
    println("{0}", e);
}
"#);
    assert_eq!(out, "1.8446744073709552e19\n1.5e-7\n1e0\n0e0\n-2.5e3\n1.23456e2\n1e-1\ninf\n-0e0\n1e-1\n");
    let out = run_both(r#"
use std::json;
void fn main() {
    v := own json::parse("[18446744073709551616, 1e16, 1e15, 0.00001, 0.000001, 1.5e-7, 123.25, -3e20, 1e300, 5e-324]").unwrap();
    println("{0}", v);
}
"#);
    assert_eq!(out, "[1.8446744073709552e19,1e16,1000000000000000.0,0.00001,1e-6,1.5e-7,123.25,-3e20,1e300,5e-324]\n");
}
