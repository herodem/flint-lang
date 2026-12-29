//! `std::serde` with `#[derive(Serialize, Deserialize)]`, the format of `std::json`, and what its traits need of the language.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_serde_test_{}_{n}", std::process::id()));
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

#[test]
fn json_of_std_types() {
    let out = run(r#"use std::json;
use std::heap::{List, HashMap, Box};
void fn main() {
    l := own json::fromString<List<i32>>("[1, 2,3 ]").unwrap();
    println("{0}", own json::toString(l).unwrap());
    ll := own json::fromString<List<List<Option<string>>>>(" [ [\"a\", null], [], [\"b\"]]").unwrap();
    println("{0}", own json::toString(ll).unwrap());
    println("{0}", own json::toStringPretty(ll).unwrap());
    m := own json::fromString<HashMap<i32, (bool, f64, char)>>("{\"5\": [true, 2, \"x\"], \"-7\": [false, 1e3, \"ž\"]}").unwrap();
    println("{0}", own json::toString(m).unwrap());
    foreach (t in [ "[1,2", "[1,]", "[1 2]", "[\"a\"]", "[1] 2", "[300]", "{\"a\":1}", "" ]) {
        match (json::fromString<List<u8>>(t)) { Ok(v) => { println("ok {0}", v.len()); } Err(e) => { println("{0}", e); } }
    }
    v := own json::fromString<json::Value>("{\"a\": [1, 2.5, \"x\\n\"], \"b\": null, \"c\": {\"d\": true}}").unwrap();
    println("{0}", own json::toString(v).unwrap());
    arr := own json::fromString<String[3]>("[\"1\",\"2\",\"3\"]").unwrap();
    println("{0}", arr[2]);
    match (json::fromString<i32[3]>("[1,2]")) { Ok(w) => { println("ok {0}", w[0]); } Err(e) => { println("{0}", e); } }
    match (json::fromString<i32[1]>("[1,2]")) { Ok(w) => { println("ok {0}", w[0]); } Err(e) => { println("{0}", e); } }
}
"#);
    assert_eq!(out, r#"[1,2,3]
[["a",null],[],["b"]]
[
  [
    "a",
    null
  ],
  [],
  [
    "b"
  ]
]
{"5":[true,2.0,"x"],"-7":[false,1000.0,"ž"]}
EOF while parsing a list at line 1 column 5
trailing comma at line 1 column 4
expected `,` or `]` at line 1 column 4
invalid type: string "a", expected u8 at line 1 column 5
trailing characters at line 1 column 5
invalid value: integer `300`, expected u8 at line 1 column 5
invalid type: map, expected a sequence at line 1 column 2
EOF while parsing a value at line 1 column 1
{"a":[1,2.5,"x\n"],"b":null,"c":{"d":true}}
3
invalid length 2, expected an array of length 3 at line 1 column 5
trailing characters at line 1 column 3
"#);
}

#[test]
fn derived_struct() {
    let out = run(r#"use std::json;
use std::heap::{List, String};
use std::serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize)]
struct Pos { f64 x; f64 y; }

#[derive(Serialize, Deserialize)]
struct Player {
    String name;
    #[serde(rename = "hp")] i32 health;
    Option<Pos> pos;
    #[serde(default)] List<String> items;
    #[serde(skip)] i32 cached;
}
void fn main() {
    p := own json::fromString<Player>("{\"name\": \"Jan\", \"hp\": 5, \"zzz\": [1, {\"a\": 2}], \"pos\": {\"x\": 1, \"y\": 2.5}}").unwrap();
    println("{0}", own json::toString(p).unwrap());
    foreach (t in ["{\"name\": \"Jan\"}", "{\"name\": 5}", "[\"A\", 1, null, [\"x\"]]", "[\"A\"]", "{\"hp\": 1, \"hp\": 2}", "7"]) {
        match (json::fromString<Player>(t)) { Ok(v) => { println("{0}", own json::toString(v).unwrap()); } Err(e) => { println("{0}", e); } }
    }
}
"#);
    assert_eq!(out, r#"{"name":"Jan","hp":5,"pos":{"x":1.0,"y":2.5},"items":[]}
missing field `hp` at line 1 column 15
invalid type: integer `5`, expected a string at line 1 column 11
{"name":"A","hp":1,"pos":null,"items":["x"]}
invalid length 1, expected struct Player with 4 elements at line 1 column 5
duplicate field `hp` at line 1 column 15
invalid type: integer `7`, expected struct Player at line 1 column 2
"#);
}

#[test]
fn derived_enums_generics_and_settings() {
    let out = run(r#"use std::json;
use std::heap::{List, String, Box, HashMap};
use std::serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize)]
enum Shape {
    Empty,
    Circle(f64),
    #[serde(rename = "box")] Rect { f64 w, f64 h, #[serde(default)] String label },
    Line(i32, i32, String),
    #[serde(skip)] Hidden,
}

#[derive(Serialize, Deserialize)]
struct Pair<A, B> { A first; List<B> rest; }

#[derive(Serialize, Deserialize)]
enum Tree<T> { Leaf(T), Node { Box<Tree<T>> left, Box<Tree<T>> right } }

#[derive(Serialize, Deserialize)]
copy struct Token { string text; u32 line; }

i32 fn seven() { return 7; }
own String fn noName() { return String::from("none"); }

#[derive(Serialize, Deserialize)]
struct Opt {
    #[serde(default = "seven")] i32 a;
    #[serde(default = "noName")] String b;
    #[serde(skip, default = "seven")] i32 c;
    i32[2] arr; (bool, char) t; HashMap<String, Shape> m;
}
#[derive(Serialize, Deserialize)]
struct Nothing { }
#[derive(Serialize, Deserialize)]
enum Color { Red, Green }

void fn show<T>(own Result<T, json::Error> r) where T : Serialize {
    match (own r) { Ok(v) => { println("{0}", own json::toString(v).unwrap()); } Err(e) => { println("{0}", e); } }
}
void fn main() {
    show(own json::fromString<List<Shape>>("[\"Empty\", {\"Circle\": 2.5}, {\"box\": {\"w\": 1, \"h\": 2}}, {\"Line\": [1, 2, \"x\"]}]"));
    foreach (t in ["\"Circle\"", "\"Nic\"", "{\"Circle\": 1, \"Empty\": 2}", "{\"Empty\": null}", "{\"Empty\": 1}", "{\"Line\": [1]}", "{\"box\": {\"w\": 1}}", "\"Hidden\"", "5"]) { show(own json::fromString<Shape>(t)); }
    match (json::toString(Shape::Hidden)) { Ok(s) => { println("{0}", s); } Err(e) => { println("{0}", e); } }
    show(own json::fromString<Pair<string, Option<i32>>>("{\"first\": \"ab\", \"rest\": [1, null]}"));
    show(own json::fromString<Tree<i32>>("{\"Node\": {\"left\": {\"Leaf\": 1}, \"right\": {\"Leaf\": 2}}}"));
    text := own String::from("[{\"text\": \"abc\", \"line\": 1}]");
    tokens := own json::fromString<List<Token>>(text).unwrap();
    println("{0} {1}", tokens[0].text, tokens[0].line);
    show(own json::fromString<Token>("{\"text\": \"a\\n\", \"line\": 1}"));
    show(own json::fromString<Opt>("{\"arr\": [1,2], \"t\": [true, \"c\"], \"m\": {\"a\": \"Empty\"}}"));
    println("{0}", json::fromString<Opt>("{\"arr\": [1,2], \"t\": [true, \"c\"], \"m\": {}}").unwrap().c);
    show(own json::fromString<Nothing>("{\"x\": 1}"));
}
"#);
    assert_eq!(out, r#"["Empty",{"Circle":2.5},{"box":{"w":1.0,"h":2.0,"label":""}},{"Line":[1,2,"x"]}]
invalid type: unit variant, expected newtype variant at line 1 column 9
unknown variant `Nic`, expected one of `Empty`, `Circle`, `box`, `Line` at line 1 column 6
trailing characters at line 1 column 13
"Empty"
invalid type: a value, expected unit variant at line 1 column 11
invalid length 1, expected tuple variant Shape::Line with 3 elements at line 1 column 12
missing field `h` at line 1 column 16
unknown variant `Hidden`, expected one of `Empty`, `Circle`, `box`, `Line` at line 1 column 9
expected value at line 1 column 1
the enum variant Shape::Hidden cannot be serialized
{"first":"ab","rest":[1,null]}
{"Node":{"left":{"Leaf":1},"right":{"Leaf":2}}}
abc 1
invalid type: string "a\n", expected a borrowed string at line 1 column 15
{"a":7,"b":"none","arr":[1,2],"t":[true,"c"],"m":{"a":"Empty"}}
7
{}
"#);
}

#[test]
fn generic_and_borrowing_structs() {
    let out = run(r#"use std::json;
use std::serde::{Serialize, Deserialize};
#[derive(Serialize, Deserialize)]
struct Buf<T, usize N> { T[N] items; i32 n; }
#[derive(Serialize)]
struct Bor { string s; }
#[derive(Serialize, Deserialize)]
struct E0 { }
void fn main() {
    println("{0}", own json::toString(Buf<i32, 3> { items = [1, 2, 3], n = 2 }).unwrap());
    b := own json::fromString<Buf<i32, 2>>("{\"items\":[4,5],\"n\":1}").unwrap();
    println("{0}", b.items[1]);
    x := 4;
    println("{0}", own json::toString(Bor { s = "a" }).unwrap());
    println("{0}", own json::toString(E0 { }).unwrap());
}
"#);
    assert_eq!(out, r#"{"items":[1,2,3],"n":2}
5
{"s":"a"}
{}
"#);
}

/// A type that names its lifetimes borrows from the text that is read, all of them.
#[test]
fn types_with_named_lifetimes() {
    let types = r##"use std::json; use std::xml; use std::heap::{List, String}; use std::serde::{Serialize, Deserialize};
#[derive(Serialize, Deserialize)] struct One { string name; i32 n; }
#[derive(Serialize, Deserialize)] struct OneL<'a> { string<'a> name; Option<string<'a>> b; }
#[derive(Serialize, Deserialize)] enum El<'a, 'b> { Nic, L(string<'a>), P(string<'a>, i32), Both { string<'a> l, string<'b> r } }
#[derive(Serialize, Deserialize)] struct G<'a, T> { string<'a> n; T v; }
#[derive(Serialize, Deserialize)] struct Out { One one; List<One> many; }
#[derive(Serialize, Deserialize)] struct Two<'a, 'b> { string<'a> f; string<'b> s; }
"##;
    let out = run(&format!("{types}{}", r##"void fn main() { t := own String::from("{\"f\":\"1\",\"s\":\"2\"}"); o := own json::fromString<Two>(t).unwrap(); println("{0}{1}", o.f, o.s); println("{0}", json::toString(o).unwrap()); l := own json::fromString<OneL>("{\"name\":\"a\",\"b\":\"c\"}").unwrap(); println("{0} {1}", l.name, l.b.unwrap()); g := own json::fromString<G<El>>("{\"n\":\"g\",\"v\":{\"Both\":{\"l\":\"1\",\"r\":\"2\"}}}").unwrap(); println("{0}", json::toString(g).unwrap()); x := own xml::fromString<Two>("<Two><f>1</f><s>2</s></Two>").unwrap(); println("{0}", x.s); }
"##));
    assert_eq!(out, "12\n{\"f\":\"1\",\"s\":\"2\"}\na c\n{\"n\":\"g\",\"v\":{\"Both\":{\"l\":\"1\",\"r\":\"2\"}}}\n2\n");
    for format in ["json", "xml"] {
        fails(
            &format!("{types}void fn main() {{ t := own String::from(\"x\"); o := own {format}::fromString<Two>(t).unwrap(); drop(own t); println(\"{{0}}\", o.f); }}\n"),
            &["cannot give away `t` because it is borrowed"],
        );
    }
}

#[test]
fn text_in_messages_is_escaped() {
    let out = run(r#"use std::json;
void fn main() { match (json::fromString<i32>("\"a\\n\\\"b\\\\ž\"")) { Ok(v) => {} Err(e) => { println("{0}", e); } } }
"#);
    assert_eq!(out, r#"invalid type: string "a\n\"b\\ž", expected i32 at line 1 column 13
"#);
}

#[test]
fn own_traits_like_serde() {
    let out = run(r#"use std::heap::{List, String};

pub trait DeError { own Self fn custom(string message); }

pub trait Visitor<'de> {
    type Value;
    void fn expecting(this, mut Writer out);
    own Result<Value, E> fn visitI64<E>(own this, i64 v) where E : DeError { return wrong(this, "number"); }
    own Result<Value, E> fn visitStr<E>(own this, string v) where E : DeError { return wrong(this, "text"); }
    own Result<Value, E> fn visitBorrowedStr<E>(own this, string<'de> v) where E : DeError { return this.visitStr(v); }
    own Result<Value, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess<'de> { return wrong(this, "list"); }
    own Result<Value, A::Error> fn visitMap<A>(own this, own A map) where A : MapAccess<'de> { return wrong(this, "map"); }
}
own Result<T, E> fn wrong<V, T, E>(V v, string what) where V : Visitor where E : DeError { return Err(own E::custom(what)); }

pub trait SeqAccess<'de> {
    type Error : DeError;
    own Result<Option<T>, Error> fn nextElement<T>(mut this) where T : Deserialize<'de>;
}
pub trait MapAccess<'de> {
    type Error : DeError;
    own Result<Option<K>, Error> fn nextKey<K>(mut this) where K : Deserialize<'de>;
    own Result<V, Error> fn nextValue<V>(mut this) where V : Deserialize<'de>;
}
pub trait Deserializer<'de> {
    type Error : DeError;
    own Result<V::Value, Error> fn deserializeAny<V>(own this, own V visitor) where V : Visitor<'de>;
    own Result<V::Value, Error> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor<'de>;
}
pub trait Deserialize<'de> {
    own Result<Self, D::Error> fn deserialize<D>(own D d) where D : Deserializer<'de>;
}
struct I32Visitor { }
impl Visitor for I32Visitor {
    type Value = i32;
    void fn expecting(this, mut Writer out) { out.write("i32"); }
    own Result<i32, E> fn visitI64<E>(own this, i64 v) where E : DeError { return Ok((i32)v); }
}
impl Deserialize for i32 {
    own Result<i32, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own I32Visitor { }); }
}

struct JsonError { String text; }
impl DeError for JsonError { own Self fn custom(string message) { return JsonError { text = own String::from(message) }; } }
struct Reader { string text; i32 at; }

struct Numbers { i32 left; }
impl Deserializer for Numbers {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        if (this.left < 0) { return visitor.visitStr("minus"); }
        return visitor.visitI64((i64)this.left);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitSeq(own Numbers { left = this.left });
    }
}
impl SeqAccess for Numbers {
    type Error = JsonError;
    own Result<Option<T>, JsonError> fn nextElement<T>(mut this) where T : Deserialize {
        if (this.left == 0) { return Ok(None); }
        T t = try T::deserialize(own Numbers { left = this.left });
        this.left -= 1;
        return Ok(Some(own t));
    }
}
struct Pt { i32 a; i32 b; }
struct PtVisitor { }
impl Visitor for PtVisitor {
    type Value = Pt;
    void fn expecting(this, mut Writer out) { out.write("struct Pt"); }
    own Result<Pt, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess {
        Option<i32> a = try seq.nextElement();
        Option<i32> b = try seq.nextElement();
        return Ok(Pt { a = a.or(0), b = b.or(0) });
    }
}
impl Deserialize for Pt {
    own Result<Pt, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeStruct("Pt", ["a", "b"], own PtVisitor { }); }
}
own Result<T, JsonError> fn fromNumbers<T>(i32 n) where T : Deserialize { return T::deserialize(own Numbers { left = n }); }

struct Reader2 { string text; }
struct TextVisitor { }
impl Visitor for TextVisitor {
    type Value = string;
    void fn expecting(this, mut Writer out) { out.write("text"); }
    own Result<string, E> fn visitBorrowedStr<E>(own this, string v) where E : DeError { return Ok(v); }
}
impl Deserialize for string {
    own Result<string, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own TextVisitor { }); }
}
impl Deserializer for Reader2 {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        return visitor.visitBorrowedStr(this.text);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitStr(name);
    }
}
own Result<T, JsonError> fn fromText<T>(string s) where T : Deserialize { return T::deserialize(own Reader2 { text = s }); }

struct Pair2 { string a; string b; }
struct Pair2V { }
impl Visitor for Pair2V {
    type Value = Pair2;
    void fn expecting(this, mut Writer out) { out.write("pair"); }
    own Result<Pair2, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess {
        Option<string> a = try seq.nextElement();
        Option<string> b = try seq.nextElement();
        return Ok(Pair2 { a = a.or("-"), b = b.or("-") });
    }
}
impl Deserialize for Pair2 { own Result<Self, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeStruct("Pair2", ["a", "b"], own Pair2V { }); } }
struct Two { string text; i32 n; }
impl SeqAccess for Two {
    type Error = JsonError;
    own Result<Option<T>, JsonError> fn nextElement<T>(mut this) where T : Deserialize {
        T t = try T::deserialize(own Reader2 { text = this.text });
        this.n += 1;
        return Ok(Some(own t));
    }
}
struct Reader3 { string text; }
impl Deserializer for Reader3 {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor { return visitor.visitBorrowedStr(this.text); }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitSeq(own Two { text = this.text, n = 0 });
    }
}
own Result<T, JsonError> fn from3<T>(string s) where T : Deserialize { return T::deserialize(own Reader3 { text = s }); }
void fn main() {
    Result<Pair2, JsonError> p = own from3("abc");
    match (p) { Ok(v) => { println("{0} {1}", v.a, v.b); } Err(e) => { println("{0}", e.text); } }
}
"#);
    assert_eq!(out, r#"abc abc
"#);
}

#[test]
fn enums_with_generic_functions() {
    let out = run(r#"trait R { type Error; own Result<i32, Self::Error> fn n(own this); }
struct A { i32 x; }
impl R for A { type Error = bool; Result<i32, bool> fn n(own this) { return Ok(this.x); } }
enum V { S(i32), N }
trait Mk { own Result<Self, D::Error> fn mk<D>(own D d) where D : R; }
trait Vis { type V; own Result<Self::V, D::Error> fn go<D>(own this, own D d) where D : R; }
struct W { }
impl Vis for W { type V = V; own Result<V, D::Error> fn go<D>(own this, own D d) where D : R { return V::mk(own d); } }
impl Mk for V { own Result<V, D::Error> fn mk<D>(own D d) where D : R { return Ok(V::S(try d.n())); } }
void fn main() { k();  W { }.go(own A { x = 4 }).unwrap(); match (own V::mk(own A { x = 4 }).unwrap()) { S(x) => { println("{0}", x); } N => {} } }
enum G<T> { S(T), N }
trait Mk2 { own Result<Self, D::Error> fn mk2<D>(own D d) where D : R; }
impl<T> Mk2 for G<T> { own Result<G<T>, D::Error> fn mk2<D>(own D d) where D : R { i32 x = try d.n(); return Ok(G::N); } }
void fn k() { G<bool> g = own G<bool>::mk2(own A { x = 4 }).unwrap(); G<i32> h = own G<i32>::mk2(own A { x = 4 }).unwrap(); }
"#);
    assert_eq!(out, r#"4
"#);
}

#[test]
fn length_of_an_array_in_a_type_argument() {
    let out = run(r#"trait Mk { own Self fn mk(); }
impl Mk for i32 { i32 fn mk() { return 1; } }
impl<T, usize N> Mk for T[N] where T : Mk, Copy { T[N] fn mk() { println("len {0}", N); return [T::mk(); N]; } }
struct Buf<T, usize N> { T[N] a; }
own T fn make<T>() where T : Mk { return T::mk(); }
impl<T, usize N> Mk for Buf<T, N> where T : Mk, Copy { own Buf<T, N> fn mk() { T[N] a = make(); return Buf { a = a }; } }
void fn main() { b := own Buf<i32, 3>::mk(); println("{0}", b.a.len); }
"#);
    assert_eq!(out, r#"len 3
3
"#);
}

#[test]
fn field_without_the_trait() {
    fails(r#"use std::serde::{Serialize, Deserialize};
struct Inner { i32 q; }
#[derive(Serialize, Deserialize)]
struct A {
    i32 x;
    Inner inner;
}
void fn main() { }
"#, &[r#"`Inner` does not have the trait `std::serde::ser::Serialize`"#, r#"main.fl:6:11"#, r#"(in the code of `#[derive(Deserialize)]`)"#]);
}

#[test]
fn unknown_setting() {
    fails(r#"use std::serde::{Serialize, Deserialize};
struct Inner { i32 q; }
#[derive(Serialize)]
struct A {
    i32 x;
    Inner inner;
}
#[derive(Serialize)]
struct B { #[serde(renam = "a")] i32 x; i32 y; }
void fn main() { }
"#, &[r#"unknown serde attribute `renam`"#, r#"main.fl:9:20"#]);
}

#[test]
fn no_std_has_no_serde() {
    fails(r#"#![noStd]
use std::serde::{Serialize, Deserialize};
#[derive(Serialize, Deserialize)]
struct A { i32 x; }
void fn main() { }
"#, &[r#"cannot use it"#]);
}

#[test]
fn two_fields_of_one_name() {
    fails(r#"use std::serde::Serialize;
#[derive(Serialize)]
struct A { i32 x; #[serde(rename = "x")] i32 y; }
void fn main() { }
"#, &[r#"main.fl:3"#]);
}

#[test]
fn borrowed_value_may_not_outlive_the_text() {
    fails(r#"use std::heap::{List, String};

pub trait DeError { own Self fn custom(string message); }

pub trait Visitor<'de> {
    type Value;
    void fn expecting(this, mut Writer out);
    own Result<Value, E> fn visitI64<E>(own this, i64 v) where E : DeError { return wrong(this, "number"); }
    own Result<Value, E> fn visitStr<E>(own this, string v) where E : DeError { return wrong(this, "text"); }
    own Result<Value, E> fn visitBorrowedStr<E>(own this, string<'de> v) where E : DeError { return this.visitStr(v); }
    own Result<Value, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess<'de> { return wrong(this, "list"); }
    own Result<Value, A::Error> fn visitMap<A>(own this, own A map) where A : MapAccess<'de> { return wrong(this, "map"); }
}
own Result<T, E> fn wrong<V, T, E>(V v, string what) where V : Visitor where E : DeError { return Err(own E::custom(what)); }

pub trait SeqAccess<'de> {
    type Error : DeError;
    own Result<Option<T>, Error> fn nextElement<T>(mut this) where T : Deserialize<'de>;
}
pub trait MapAccess<'de> {
    type Error : DeError;
    own Result<Option<K>, Error> fn nextKey<K>(mut this) where K : Deserialize<'de>;
    own Result<V, Error> fn nextValue<V>(mut this) where V : Deserialize<'de>;
}
pub trait Deserializer<'de> {
    type Error : DeError;
    own Result<V::Value, Error> fn deserializeAny<V>(own this, own V visitor) where V : Visitor<'de>;
    own Result<V::Value, Error> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor<'de>;
}
pub trait Deserialize<'de> {
    own Result<Self, D::Error> fn deserialize<D>(own D d) where D : Deserializer<'de>;
}
struct I32Visitor { }
impl Visitor for I32Visitor {
    type Value = i32;
    void fn expecting(this, mut Writer out) { out.write("i32"); }
    own Result<i32, E> fn visitI64<E>(own this, i64 v) where E : DeError { return Ok((i32)v); }
}
impl Deserialize for i32 {
    own Result<i32, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own I32Visitor { }); }
}

struct JsonError { String text; }
impl DeError for JsonError { own Self fn custom(string message) { return JsonError { text = own String::from(message) }; } }
struct Reader { string text; i32 at; }

struct Numbers { i32 left; }
impl Deserializer for Numbers {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        if (this.left < 0) { return visitor.visitStr("minus"); }
        return visitor.visitI64((i64)this.left);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitSeq(own Numbers { left = this.left });
    }
}
impl SeqAccess for Numbers {
    type Error = JsonError;
    own Result<Option<T>, JsonError> fn nextElement<T>(mut this) where T : Deserialize {
        if (this.left == 0) { return Ok(None); }
        T t = try T::deserialize(own Numbers { left = this.left });
        this.left -= 1;
        return Ok(Some(own t));
    }
}
struct Pt { i32 a; i32 b; }
struct PtVisitor { }
impl Visitor for PtVisitor {
    type Value = Pt;
    void fn expecting(this, mut Writer out) { out.write("struct Pt"); }
    own Result<Pt, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess {
        Option<i32> a = try seq.nextElement();
        Option<i32> b = try seq.nextElement();
        return Ok(Pt { a = a.or(0), b = b.or(0) });
    }
}
impl Deserialize for Pt {
    own Result<Pt, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeStruct("Pt", ["a", "b"], own PtVisitor { }); }
}
own Result<T, JsonError> fn fromNumbers<T>(i32 n) where T : Deserialize { return T::deserialize(own Numbers { left = n }); }

struct Reader2 { string text; }
struct TextVisitor { }
impl Visitor for TextVisitor {
    type Value = string;
    void fn expecting(this, mut Writer out) { out.write("text"); }
    own Result<string, E> fn visitBorrowedStr<E>(own this, string v) where E : DeError { return Ok(v); }
}
impl Deserialize for string {
    own Result<string, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own TextVisitor { }); }
}
impl Deserializer for Reader2 {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        return visitor.visitBorrowedStr(this.text);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        String local = own String::from("local");
        return visitor.visitBorrowedStr(local);
    }
}
own Result<T, JsonError> fn fromText<T>(string s) where T : Deserialize { return T::deserialize(own Reader2 { text = s }); }
void fn main() {
    mut Result<string, JsonError> p = own fromText("abc");
    {
        String s = own String::from("hello");
        p = own fromText(s);
    }
    match (p) { Ok(v) => { println("{0}", v); } Err(e) => { println("{0}", e.text); } }
}
"#, &[r#"cannot return a borrow of the local variable `local`"#, r#"`p` borrows `s`, which no longer exists"#]);
}

#[test]
fn borrowed_value_of_a_local_text() {
    fails(r#"use std::heap::{List, String};

pub trait DeError { own Self fn custom(string message); }

pub trait Visitor<'de> {
    type Value;
    void fn expecting(this, mut Writer out);
    own Result<Value, E> fn visitI64<E>(own this, i64 v) where E : DeError { return wrong(this, "number"); }
    own Result<Value, E> fn visitStr<E>(own this, string v) where E : DeError { return wrong(this, "text"); }
    own Result<Value, E> fn visitBorrowedStr<E>(own this, string<'de> v) where E : DeError { return this.visitStr(v); }
    own Result<Value, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess<'de> { return wrong(this, "list"); }
    own Result<Value, A::Error> fn visitMap<A>(own this, own A map) where A : MapAccess<'de> { return wrong(this, "map"); }
}
own Result<T, E> fn wrong<V, T, E>(V v, string what) where V : Visitor where E : DeError { return Err(own E::custom(what)); }

pub trait SeqAccess<'de> {
    type Error : DeError;
    own Result<Option<T>, Error> fn nextElement<T>(mut this) where T : Deserialize<'de>;
}
pub trait MapAccess<'de> {
    type Error : DeError;
    own Result<Option<K>, Error> fn nextKey<K>(mut this) where K : Deserialize<'de>;
    own Result<V, Error> fn nextValue<V>(mut this) where V : Deserialize<'de>;
}
pub trait Deserializer<'de> {
    type Error : DeError;
    own Result<V::Value, Error> fn deserializeAny<V>(own this, own V visitor) where V : Visitor<'de>;
    own Result<V::Value, Error> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor<'de>;
}
pub trait Deserialize<'de> {
    own Result<Self, D::Error> fn deserialize<D>(own D d) where D : Deserializer<'de>;
}
struct I32Visitor { }
impl Visitor for I32Visitor {
    type Value = i32;
    void fn expecting(this, mut Writer out) { out.write("i32"); }
    own Result<i32, E> fn visitI64<E>(own this, i64 v) where E : DeError { return Ok((i32)v); }
}
impl Deserialize for i32 {
    own Result<i32, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own I32Visitor { }); }
}

struct JsonError { String text; }
impl DeError for JsonError { own Self fn custom(string message) { return JsonError { text = own String::from(message) }; } }
struct Reader { string text; i32 at; }

struct Numbers { i32 left; }
impl Deserializer for Numbers {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        if (this.left < 0) { return visitor.visitStr("minus"); }
        return visitor.visitI64((i64)this.left);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitSeq(own Numbers { left = this.left });
    }
}
impl SeqAccess for Numbers {
    type Error = JsonError;
    own Result<Option<T>, JsonError> fn nextElement<T>(mut this) where T : Deserialize {
        if (this.left == 0) { return Ok(None); }
        T t = try T::deserialize(own Numbers { left = this.left });
        this.left -= 1;
        return Ok(Some(own t));
    }
}
struct Pt { i32 a; i32 b; }
struct PtVisitor { }
impl Visitor for PtVisitor {
    type Value = Pt;
    void fn expecting(this, mut Writer out) { out.write("struct Pt"); }
    own Result<Pt, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess {
        Option<i32> a = try seq.nextElement();
        Option<i32> b = try seq.nextElement();
        return Ok(Pt { a = a.or(0), b = b.or(0) });
    }
}
impl Deserialize for Pt {
    own Result<Pt, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeStruct("Pt", ["a", "b"], own PtVisitor { }); }
}
own Result<T, JsonError> fn fromNumbers<T>(i32 n) where T : Deserialize { return T::deserialize(own Numbers { left = n }); }

struct Reader2 { string text; }
struct TextVisitor { }
impl Visitor for TextVisitor {
    type Value = string;
    void fn expecting(this, mut Writer out) { out.write("text"); }
    own Result<string, E> fn visitBorrowedStr<E>(own this, string v) where E : DeError { return Ok(v); }
}
impl Deserialize for string {
    own Result<string, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeAny(own TextVisitor { }); }
}
impl Deserializer for Reader2 {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor {
        return visitor.visitBorrowedStr(this.text);
    }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitStr(name);
    }
}
own Result<T, JsonError> fn fromText<T>(string s) where T : Deserialize { return T::deserialize(own Reader2 { text = s }); }

struct Pair2 { string a; string b; }
struct Pair2V { }
impl Visitor for Pair2V {
    type Value = Pair2;
    void fn expecting(this, mut Writer out) { out.write("pair"); }
    own Result<Pair2, A::Error> fn visitSeq<A>(own this, own A seq) where A : SeqAccess {
        Option<string> a = try seq.nextElement();
        Option<string> b = try seq.nextElement();
        return Ok(Pair2 { a = a.or("-"), b = b.or("-") });
    }
}
impl Deserialize for Pair2 { own Result<Self, D::Error> fn deserialize<D>(own D d) where D : Deserializer { return d.deserializeStruct("Pair2", ["a", "b"], own Pair2V { }); } }
struct Two { string text; i32 n; }
impl SeqAccess for Two {
    type Error = JsonError;
    own Result<Option<T>, JsonError> fn nextElement<T>(mut this) where T : Deserialize {
        T t = try T::deserialize(own Reader2 { text = this.text });
        this.n += 1;
        return Ok(Some(own t));
    }
}
struct Reader3 { string text; }
impl Deserializer for Reader3 {
    type Error = JsonError;
    own Result<V::Value, JsonError> fn deserializeAny<V>(own this, own V visitor) where V : Visitor { return visitor.visitBorrowedStr(this.text); }
    own Result<V::Value, JsonError> fn deserializeStruct<V>(own this, string name, string[] fields, own V visitor) where V : Visitor {
        return visitor.visitSeq(own Two { text = this.text, n = 0 });
    }
}
own Result<T, JsonError> fn from3<T>(string s) where T : Deserialize { return T::deserialize(own Reader3 { text = s }); }
own Result<T, JsonError> fn load<T>(string s) where T : Deserialize { String x = own String::from(s); return from3(x); }
void fn main() {
    Result<Pair2, JsonError> p = own from3("abc");
    match (p) { Ok(v) => { println("{0} {1}", v.a, v.b); } Err(e) => { println("{0}", e.text); } }
}
"#, &[r#"cannot return a borrow of the local variable `x`"#]);
}

#[test]
fn text_kept_behind_a_mut_borrow() {
    fails(r#"use std::heap::{String, List};
struct P { &'a mut List<string> out; }
impl P { void fn f(mut this, string v) { this.out.push(v); } }
void fn main() { }
void fn g(mut P p, string v) { p.f(v); }
"#, &[r#"cannot store something borrowed in `this.out`"#, r#"cannot store borrowed text in `p`"#]);
}

#[test]
fn associated_type_must_be_static() {
    fails(r#"trait A { type E : 'static; own E fn e(this); }
struct S { string t; }
impl A for S { type E = S; own S fn e(this) { return S { t = "x" }; } }
void fn main() { }
"#, &[r#"`S` may borrow something that ends, but `trait A` needs `type E : 'static`"#]);
}

#[test]
fn associated_type_must_have_its_trait() {
    fails(r#"trait B { void fn x(this); }
trait A { type E : B; own E fn e(this); }
struct S { string t; }
impl A for S { type E = S; own S fn e(this) { return S { t = "x" }; } }
void fn main() { }
"#, &[r#"`S` does not have the trait `B`, which `trait A` needs of its `type E`"#]);
}

#[test]
fn result_of_a_trait_method_1() {
    fails(r#"use std::heap::String;
trait Get { type V; own V fn get(own this, string s); }
struct G { }
impl Get for G { type V = string; string fn get(own this, string s) { return s; } }
own X::V fn leak<X>(own X g) where X : Get { String l = own String::from("local text here"); return g.get(l); }
void fn main() { string s = leak(own G { }); println("{0}", s); }
"#, &[r#"cannot borrow from `s`"#]);
}

#[test]
fn result_of_a_trait_method_2() {
    fails(r#"use std::heap::String;
trait Get { type V; own Result<V, i32> fn get(own this, string s); }
struct G { }
impl Get for G { type V = string; Result<string, i32> fn get(own this, string s) { return Ok(s); } }
own Result<X::V, i32> fn leak<X>(own X g) where X : Get { String l = own String::from("local text here"); return g.get(l); }
void fn main() { Result<string, i32> s = leak(own G { }); match (s) { Ok(v) => { println("{0}", v); } Err(e) => { } } }
"#, &[r#"cannot borrow from `s`"#]);
}

#[test]
fn result_of_a_trait_method_3() {
    fails(r#"use std::heap::String;
trait Get<'a> { type V; own Result<V, i32> fn get(own this, string<'a> s); }
struct G { }
impl Get<'a> for G { type V = string; Result<string<'a>, i32> fn get(own this, string<'a> s) { return Ok(s); } }
own Result<X::V, i32> fn leak<X>(own X g) where X : Get { String l = own String::from("local text here"); return g.get(l); }
void fn main() { Result<string, i32> s = leak(own G { }); match (s) { Ok(v) => { println("{0}", v); } Err(e) => { } } }
"#, &[r#"cannot return a borrow of the local variable `l`"#]);
}
