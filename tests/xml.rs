//! `std::xml`: writing and reading with `#[derive(Serialize, Deserialize)]`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_xml_test_{}_{n}", std::process::id()));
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

fn run(src: &str) -> String {
    run_files(&[("main.fl", src)])
}

#[test]
fn write_and_read_back() {
    let out = run(r#"use std::xml;
use std::heap::{List, String, HashMap};
use std::serde::{Serialize, Deserialize};
#[derive(Serialize, Deserialize)]
enum Shape { Empty, Circle(f64), Rect { f64 w, f64 h }, Line(i32, i32) }
#[derive(Serialize, Deserialize)]
struct Link { #[serde(rename = "@href")] String href; #[serde(rename = "@rel")] Option<String> rel; #[serde(rename = "$text")] String text; }
#[derive(Serialize, Deserialize)]
struct Player {
    #[serde(rename = "@id")] u32 id;
    String name;
    #[serde(default)] List<String> item;
    Shape shape; #[serde(default)] List<Shape> more;
    Option<i32> age; Link link; #[serde(default)] HashMap<String, bool> flags;
}
void fn main() {
    mut flags := own HashMap<String, bool>::new(); flags.insert(own String::from("a"), true);
    p := own Player { id = 7, name = own String::from("Jan <&> \"x\""), item = own List<String>::of([own String::from("a"), own String::from("")]), shape = Shape::Circle(2.5),
        more = own List<Shape>::of([Shape::Empty, Shape::Rect { w = 1.0, h = 2.0 }, Shape::Line(1, 2)]), age = None,
        link = Link { href = own String::from("a\"<b"), rel = None, text = own String::from("T&T") }, flags = own flags };
    println("{0}", own xml::toString(p).unwrap());
    println("{0}", own xml::toStringPretty(p).unwrap());
    println("{0}", own xml::toStringWithRoot("n", 5).unwrap());
    println("{0}", own xml::toString(Shape::Circle(1.5)).unwrap());
    println("{0}", own xml::toString(Shape::Empty).unwrap());
    match (xml::toString(5)) { Ok(s) => {} Err(e) => { println("{0}", e); } }
    t := own xml::toString(p).unwrap();
    q := own xml::fromString<Player>(t).unwrap();
    println("same {0}", t == own xml::toString(q).unwrap());
    u := own xml::toStringPretty(p).unwrap();
    r := own xml::fromString<Player>(u).unwrap();
    println("same {0}", t == own xml::toString(r).unwrap());
}
"#);
    assert_eq!(out, r#"<Player id="7"><name>Jan &lt;&amp;&gt; "x"</name><item>a</item><item/><shape><Circle>2.5</Circle></shape><more>Empty</more><more><Rect><w>1</w><h>2</h></Rect></more><more><Line>1</Line><Line>2</Line></more><link href="a&quot;&lt;b">T&amp;T</link><flags><a>true</a></flags></Player>
<Player id="7">
  <name>Jan &lt;&amp;&gt; "x"</name>
  <item>a</item>
  <item/>
  <shape>
    <Circle>2.5</Circle>
  </shape>
  <more>Empty</more>
  <more>
    <Rect>
      <w>1</w>
      <h>2</h>
    </Rect>
  </more>
  <more>
    <Line>1</Line>
    <Line>2</Line>
  </more>
  <link href="a&quot;&lt;b">T&amp;T</link>
  <flags>
    <a>true</a>
  </flags>
</Player>
<n>5</n>
<Circle>1.5</Circle>
<Empty/>
the top element has no name; write it with `xml::toStringWithRoot(name, value)`
same true
same true
"#);
}

#[test]
fn read() {
    let out = run(r#"use std::xml;
use std::heap::{List, String, HashMap, Box};
use std::serde::{Serialize, Deserialize};
#[derive(Serialize, Deserialize)]
enum Shape { Empty, Circle(f64), Rect { f64 w, f64 h }, Line(i32, i32) }
#[derive(Serialize, Deserialize)]
struct P { #[serde(rename = "@id")] u32 id; string name; Option<i32> age; Option<string> note; bool on; char c; }
#[derive(Serialize, Deserialize)]
struct L { List<P> p; }
#[derive(Serialize, Deserialize)]
struct N { i32 v; #[serde(default)] List<N> n; }
#[derive(Serialize, Deserialize)]
struct T3 { (i32, String) pair; i32[3] three; }
#[derive(Serialize, Deserialize)]
struct Txt { #[serde(rename = "$text")] String t; }
#[derive(Serialize, Deserialize)]
struct G { Shape s; }

void fn tryOne<T>(string t) where T : Deserialize, Serialize {
    match (xml::fromString<T>(t)) { Ok(v) => { println("OK  {0}", own xml::toString(v).unwrap()); } Err(e) => { println("ERR {0}", e); } }
}
void fn main() {
    tryOne<P>("<?xml version=\"1.0\"?>\n<!DOCTYPE p [<!ENTITY a \"b\">]>\n<!-- hi --><p id='3' ><name>Ab c</name><age> 5 </age><on>true</on><c>&#x17E;</c></p>\n<!-- end -->\n");
    tryOne<P>("<p id='3'><name>A&amp;b</name><on>true</on><c>x</c></p>");
    tryOne<L>("<l><p id='1'><name/><on>1</on><c>a</c></p><q/><p id='2'><name><![CDATA[<x>]]></name><on>0</on><c>b</c></p></l>");
    tryOne<N>("<n><v>1</v><n><v>2</v><n><v>3</v></n></n><n><v>4</v></n></n>");
    tryOne<T3>("<t><pair>1</pair><pair>a &quot;&#65;&quot;</pair><three>1</three><three>2</three><three>3</three></t>");
    tryOne<T3>("<t><pair>1</pair><pair>a</pair><three>1</three><three>2</three></t>");
    tryOne<Txt>("<t>a<!-- c -->b\r\n<![CDATA[&]]></t>");
    tryOne<Shape>("<Rect><w>1</w><h>2.5</h></Rect>");
    tryOne<Shape>("<Empty/>");
    tryOne<Shape>("<Line>1</Line>");
    tryOne<G>("<g><s>Empty</s></g>");
    tryOne<G>("<g><s><Empty/></s></g>");
    tryOne<G>("<g><s>\n <Line>1</Line>\n <Line>2</Line>\n</s></g>");
    tryOne<G>("<g><s><Line>1</Line></s></g>");
    tryOne<G>("<g>\n<s>Nope</s></g>");
    tryOne<G>("<g>\n<s>Circle</s></g>");
    tryOne<G>("<g></g>");
    tryOne<P>("<p id='x'></p>");
    tryOne<P>("<p id='1'><name>a</name><name>b</name></p>");
    tryOne<P>("<p id='1'>\n  <name>a</name>\n  <on>maybe</on></p>");
    tryOne<P>("<p id='1'>\n  <name>a</name>\n  <age>300000000000</age></p>");
    tryOne<P>("<p id='1'>\n  <name><b/></name></p>");
    tryOne<N>("<n><v>1</w></n>");
    tryOne<N>("<n><v>1</v>");
    tryOne<N>("<n a='1' a='2'/>");
    tryOne<N>("<n a='1'b='2'/>");
    tryOne<N>("<n><v>&nbsp;</v></n>");
    tryOne<N>("<n><v>1 & 2</v></n>");
    tryOne<N>("<n><v>1</v></n><n/>");
    tryOne<N>("  ");
    tryOne<N>("hello");
    tryOne<N>("<n><!-- a </n>");
    mut deep := own String::new();
    for (mut i32 i = 0; i < 200; i++) { deep.append("<n>"); }
    tryOne<N>(deep);
    match (xml::fromString<i32>("<a>5</a>")) { Ok(v) => { println("{0}", v); } Err(e) => { println("ERR {0}", e); } }
    match (xml::fromString<List<i32>>("<a>5</a>")) { Ok(v) => { println("{0}", v.len()); } Err(e) => { println("ERR {0}", e); } }
    match (xml::fromString<HashMap<String, i32>>("<a x='1'><b>2</b></a>")) { Ok(v) => { println("{0}", v.len()); } Err(e) => { println("ERR {0}", e); } }
}
"#);
    assert_eq!(out, r#"OK  <P id="3"><name>Ab c</name><age>5</age><on>true</on><c>ž</c></P>
ERR invalid type: string "A&b", expected a borrowed string at line 1 column 12
OK  <L><p id="1"><name/><on>true</on><c>a</c></p><p id="2"><name>&lt;x&gt;</name><on>false</on><c>b</c></p></L>
OK  <N><v>1</v><n><v>2</v><n><v>3</v></n></n><n><v>4</v></n></N>
OK  <T3><pair>1</pair><pair>a "A"</pair><three>1</three><three>2</three><three>3</three></T3>
ERR invalid length 2, expected an array of length 3 at line 1 column 33
OK  <Txt>ab
&amp;</Txt>
OK  <Rect><w>1</w><h>2.5</h></Rect>
OK  <Empty/>
ERR XML has one top element; put a struct around the enum at line 1 column 2
OK  <G><s>Empty</s></G>
OK  <G><s>Empty</s></G>
OK  <G><s><Line>1</Line><Line>2</Line></s></G>
ERR invalid length 1, expected tuple variant Shape::Line with 2 elements at line 1 column 5
ERR unknown variant `Nope`, expected one of `Empty`, `Circle`, `Rect`, `Line` at line 2 column 2
ERR invalid type: unit variant, expected newtype variant at line 2 column 2
ERR missing field `s` at line 1 column 2
ERR invalid type: string "x", expected u32 at line 1 column 4
ERR duplicate field `name` at line 1 column 2
ERR invalid type: string "maybe", expected a boolean at line 3 column 4
ERR invalid value: integer `300000000000`, expected i32 at line 3 column 4
ERR expected text, found the element `<b>` at line 2 column 10
ERR expected `</v>`, found `</w>` at line 1 column 8
ERR the element `<n>` does not end at line 1 column 2
ERR the attribute `a` is there twice at line 1 column 10
ERR expected a space, `>` or `/>` at line 1 column 9
ERR unknown character `&nbsp;` at line 1 column 7
ERR `&` starts a character like `&lt;`; for the sign itself write `&amp;` at line 1 column 9
ERR only one element can be at the top at line 1 column 16
ERR there is no element at line 1 column 3
ERR expected an element at line 1 column 1
ERR a comment does not end at line 1 column 4
ERR the elements are too deep in each other at line 1 column 388
5
ERR a list needs a field of a struct or a variant, whose element it repeats at line 1 column 2
2
"#);
}

#[test]
fn write_errors() {
    let out = run(r#"use std::xml;
use std::heap::{List, String, HashMap};
use std::serde::{Serialize, Deserialize};
#[derive(Serialize)]
struct Deep { List<List<i32>> rows; }
#[derive(Serialize)]
struct Bad { #[serde(rename = "two words")] i32 a; }
#[derive(Serialize)]
struct At { #[serde(rename = "@a")] List<i32> a; }
#[derive(Serialize)]
#[serde(rename = "note")]
struct Note { #[serde(rename = "@lang")] Option<string> lang; #[serde(rename = "$text")] string text; Option<i32> n; }
#[derive(Serialize)]
enum E { Line(i32, i32) }
void fn show<T>(T v) where T : Serialize { match (xml::toString(v)) { Ok(s) => { println("{0}", s); } Err(e) => { println("ERR {0}", e); } } }
void fn main() {
    show(Note { lang = Some("cs"), text = "čau <b>", n = None });
    println("{0}", own xml::toStringPretty(Note { lang = None, text = "a", n = Some(3) }).unwrap());
    show(Deep { rows = own List<List<i32>>::of([own List<i32>::of([1])]) });
    show(Bad { a = 1 }); show(At { a = own List<i32>::of([1]) }); show(E::Line(1, 2)); show(1.5); show(Some("a"));
    show(own List<i32>::of([1, 2]));
    mut m := own HashMap<i32, i32>::new(); m.insert(5, 6);
    match (xml::toStringWithRoot("m", m)) { Ok(s) => { println("{0}", s); } Err(e) => { println("ERR {0}", e); } }
    mut k := own HashMap<String, i32>::new(); k.insert(own String::from("@a"), 6);
    println("{0}", own xml::toStringWithRoot("m", k).unwrap());
    match (xml::toStringWithRoot("", 1)) { Ok(s) => { println("{0}", s); } Err(e) => { println("ERR {0}", e); } }
}
"#);
    assert_eq!(out, r#"<note lang="cs">čau &lt;b&gt;</note>
<note>a<n>3</n></note>
ERR a list in a list has no element of its own in XML; put a struct around it
ERR `two words` cannot be the name of an element or an attribute
ERR an attribute can only be a number, a text, a `bool` or a variant without data
ERR XML has one top element; put a struct around the enum
ERR the top element has no name; write it with `xml::toStringWithRoot(name, value)`
ERR the top element has no name; write it with `xml::toStringWithRoot(name, value)`
ERR XML has one top element; put a struct around the list
ERR `5` cannot be the name of an element or an attribute
<m a="6"/>
ERR `` cannot be the name of an element or an attribute
"#);
}
