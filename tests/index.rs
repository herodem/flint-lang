//! Indexers: `impl Index<K>` / `IndexMut<K>` (`cfg["port"]`, one per key type).


const TAG: &str = "index";

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn strip(b: &[u8]) -> String {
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
}

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a one-file program: (success, stdout, stderr).
fn run_mode(src: &str, interp: bool) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_{}_test_{}_{n}", TAG, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.arg("run");
    if interp {
        cmd.arg("--interp");
    }
    let out = cmd.arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (with clang) natively: both must
/// succeed with the same output; gives the output.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run_mode(src, true);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(src, false);
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
        assert!(nok, "native run failed:\n{nerr}");
        assert_eq!(out, nout, "native output differs");
    }
    out
}

/// A program that runs into a runtime error (in both): the interpreter's stderr.
#[allow(dead_code)]
fn run_fails(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected a runtime error");
    if have_clang() {
        let (nok, _, nerr) = run_mode(src, false);
        assert!(!nok, "expected a native runtime error");
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
    }
    err
}

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}

const CONFIG: &str = r#"
use std::heap::{Box, List, String};
struct Entry { String key; i32 value; List<i32> hist; }
struct Config { List<Entry> items; }
impl Config {
    usize fn find(this, string key) {
        for (mut i := 0; i < this.items.len(); i++) {
            if (this.items[i].key == key) { return i; }
        }
        panic("no such key");
    }
    void fn add(mut this, string key, i32 value) {
        this.items.push(own Entry { key = own String::from(key), value = value, hist = own List<i32>::new() });
    }
}
impl Index<string> for Config {
    type Output = Entry;
    Entry fn index(this, string key) { return this.items[this.find(key)]; }
}
impl IndexMut<string> for Config {
    type Output = Entry;
    mut Entry fn indexMut(mut this, string key) { return this.items[this.find(key)]; }
}
impl Index<usize> for Config {
    type Output = i32;
    i32 fn index(this, usize i) { return this.items[i].value; }
}
"#;

#[test]
fn indexers_read_and_change() {
    let out = run_ok(&format!("{CONFIG}{}", r#"
void fn main() {
    mut c := own Config { items = own List<Entry>::new() };
    c.add("port", 80);
    c.add("debug", 1);
    println("{0}", c["port"].value);
    println("{0}", c[1]);
    c["port"].value = 8080;
    c["debug"].value++;
    c["debug"].hist.push(5);
    println("{0}", c[0]);
    println("{0}", c["debug"].value);
    println("{0}", c["debug"].hist.len());
    e := c["port"];
    println("{0}", e.key);
    k := "debug";
    println("{0}", c[k].value + c[0]);
}
"#));
    assert_eq!(out, "80\n1\n8080\n2\n1\nport\n8082\n");
}

#[test]
fn indexer_through_a_mutex_and_a_param() {
    let out = run_ok(&format!("{CONFIG}{}", r#"
use std::sync::Mutex;
static Mutex<Config> CFG = own Mutex::new(own Config { items = own List<Entry>::new() });
void fn bump(mut Config c, string key) {
    c[key].value += 10;
}
void fn main() {
    {
        mut g := own CFG.lock().unwrap();
        g.add("a", 1);
        (*g)["a"].value = 2;
    }
    g := own CFG.lock().unwrap();
    println("{0}", (*g)["a"].value);
    mut c := own Config { items = own List<Entry>::new() };
    c.add("b", 5);
    bump(mut c, "b");
    println("{0}", c["b"].value);
}
"#));
    assert_eq!(out, "2\n15\n");
}

#[test]
fn indexer_errors() {
    let err = check_err(&format!("{CONFIG}{}", r#"
void fn main() {
    c := Config { items = own List<Entry>::new() };
    println("{0}", c[true]);
    c["a"].value = 3;
    c[0] = 5;
}
"#));
    assert!(err.contains("has no indexer for a key of type `bool`"), "{err}");
    assert!(err.contains("cannot change `c"), "{err}");
    assert!(err.contains("has `Index<usize>` but not `IndexMut<usize>`"), "{err}");
}

#[test]
fn indexer_impl_must_match() {
    let err = check_err(r#"
struct Bag { i32[3] v; }
impl Index for Bag { type Output = i32; i32 fn index(this, usize i) { return this.v[i]; } }
impl IndexMut<usize> for Bag { type Output = i32[3]; mut i32[3] fn indexMut(mut this, usize i) { return this.v; } }
impl Comparable<i32> for Bag { i32 fn compare(this, Bag o) { return 0; } }
void fn main() { }
"#);
    assert!(err.contains("trait `Index` needs 1 type argument(s): `Index<K>`"), "{err}");
    assert!(err.contains("trait `Comparable` takes no type arguments"), "{err}");
}

const COUNTS: &str = r#"
use std::heap::{Box, List, String};
struct Counts { List<String> keys; List<i32> values; }
impl Counts {
    usize fn find(mut this, string key) {
        for (mut i := 0; i < this.keys.len(); i++) {
            if (this.keys[i] == key) { return i; }
        }
        this.keys.push(own String::from(key));
        this.values.push(0);
        return this.keys.len() - 1;
    }
    mut i32 fn at(mut this, usize i) { return this.values[i]; }
}
impl Index<string> for Counts {
    type Output = i32;
    i32 fn index(this, string key) {
        for (mut i := 0; i < this.keys.len(); i++) {
            if (this.keys[i] == key) { return this.values[i]; }
        }
        return 0;
    }
}
impl IndexMut<string> for Counts {
    type Output = i32;
    mut i32 fn indexMut(mut this, string key) {
        i := this.find(key);
        return this.values[i];
    }
}
own Counts fn newCounts() {
    return Counts { keys = own List<String>::new(), values = own List<i32>::new() };
}
"#;

#[test]
fn numbers_are_written_through_index_mut() {
    let out = run_ok(&format!("{COUNTS}{}", r#"
void fn inc(mut i32 x) { x++; }
void fn main() {
    mut c := own newCounts();
    c["a"] += 1;
    c["a"] += 1;
    c["b"] = 5;
    inc(mut c["b"]);
    c["b"]++;
    x := c["a"];
    println("{0}", x);
    println("{0}", c["b"]);
    println("{0}", c["zzz"]);
    y := c.at(1);
    println("{0}", y);
}
"#));
    assert_eq!(out, "2\n7\n0\n7\n");
}

#[test]
fn indexer_through_a_wrapper() {
    let out = run_ok(&format!("{COUNTS}{}", r#"
use std::sync::Mutex;
static Mutex<Counts> WORDS = own Mutex::new(own Counts { keys = own List<String>::new(), values = own List<i32>::new() });
void fn count(string w) {
    mut g := own WORDS.lock().unwrap();
    g[w] += 1;
}
void fn main() {
    count("x");
    count("y");
    count("x");
    g := own WORDS.lock().unwrap();
    println("{0}", g["x"]);
    println("{0}", g["y"]);
    mut b := own Box::new(own newCounts());
    b["k"] = 3;
    println("{0}", b["k"]);
}
"#));
    assert_eq!(out, "2\n1\n3\n");
}

#[test]
fn own_deref_to_a_number() {
    let out = run_ok(r#"
struct Counter { i32 n; }
impl Deref for Counter { type Target = i32; i32 fn deref(this) { return this.n; } }
impl DerefMut for Counter { mut i32 fn derefMut(mut this) { return this.n; } }
void fn main() {
    mut c := own Counter { n = 1 };
    *c += 5;
    (*c)++;
    println("{0}", *c);
    println("{0}", c.n);
}
"#);
    assert_eq!(out, "7\n7\n");
}

#[test]
fn numbers_are_never_borrowed_into_variables() {
    for (code, msg) in [
        (r#"mut r := mut c["a"]; r += 10;"#, "cannot be borrowed"),
        ("mut r := mut c.at(0); r += 1;", "cannot be borrowed into a variable"),
        ("mut b := own Box::new(5); mut r := mut *b; r += 1;", "cannot be borrowed into a variable"),
        ("mut b := own Box::new(5); mut r := mut b.getMut(); r += 1;", "`&mut *r` to keep a borrow"),
    ] {
        let err = check_err(&format!("{COUNTS}void fn main() {{\n    mut c := own newCounts();\n    c[\"a\"] = 1;\n    {code}\n}}\n"));
        assert!(err.contains(msg), "{code}:\n{err}");
        assert!(err.contains("parameter"), "{code}:\n{err}");
    }
}

#[test]
fn numbers_inside_wrappers_are_lent_to_mut_params() {
    let out = run_ok(&format!("{COUNTS}{}", r#"
use std::sync::Mutex;
struct P { i32 hp; }
void fn inc(mut i32 x) { x++; }
void fn heal(mut P p) { p.hp += 10; }
static Mutex<i32> N = own Mutex::new(1);
void fn main() {
    mut b := own Box::new(5);
    inc(mut *b);
    println("{0}", *b);
    mut g := own N.lock().unwrap();
    inc(mut *g);
    println("{0}", *g);
    mut bp := own Box::new(own P { hp = 1 });
    heal(mut *bp);
    println("{0}", (*bp).hp);
    mut c := own newCounts();
    c["a"] = 1;
    inc(mut c.at(0));
    println("{0}", c["a"]);
}
"#));
    assert_eq!(out, "6\n2\n11\n2\n");
}

#[test]
fn type_aliases_follow_the_same_rules() {
    let src = r#"
use std::heap::{List, String};
type int = i32;
type Num = int;
enum Color { Red, Green, Blue }
type Col = Color;
struct Counts { List<String> keys; List<Num> values; }
impl Counts {
    usize fn find(mut this, string key) {
        for (mut i := 0; i < this.keys.len(); i++) {
            if (this.keys[i] == key) { return i; }
        }
        this.keys.push(own String::from(key));
        this.values.push(0);
        return this.keys.len() - 1;
    }
    mut Num fn at(mut this, usize i) { return this.values[i]; }
}
impl Index<string> for Counts {
    type Output = int;
    int fn index(this, string key) {
        for (mut i := 0; i < this.keys.len(); i++) {
            if (this.keys[i] == key) { return this.values[i]; }
        }
        return 0;
    }
}
impl IndexMut<string> for Counts {
    type Output = int;
    mut int fn indexMut(mut this, string key) {
        i := this.find(key);
        return this.values[i];
    }
}
struct Paint { Col c; }
impl Paint { mut Col fn color(mut this) { return this.c; } }
void fn inc(mut Num x) { x++; }
void fn setBlue(mut Col c) { c = Color::Blue; }
"#;
    let out = run_ok(&format!("{src}{}", r#"
void fn main() {
    mut c := own Counts { keys = own List<String>::new(), values = own List<int>::new() };
    c["a"] += 1;
    c["a"]++;
    c["b"] = 5;
    inc(mut c["b"]);
    inc(mut c.at(0));
    int x = c["a"];
    println("{0}", x);
    println("{0}", c["b"]);
    mut p := own Paint { c = Color::Red };
    setBlue(mut p.color());
    println("{0}", p.c);
    Col k = p.color();
    println("{0}", k);
}
"#));
    assert_eq!(out, "3\n6\nBlue\nBlue\n");
    for code in [r#"mut r := mut c["a"];"#, "mut r := mut c.at(0);", "mut r := mut p.color();"] {
        let err = check_err(&format!(
            "{src}void fn main() {{\n    mut c := Counts {{ keys = own List<String>::new(), values = own List<int>::new() }};\n    mut p := Paint {{ c = Color::Red }};\n    {code}\n}}\n"
        ));
        assert!(err.contains("cannot be borrowed"), "{code}:\n{err}");
    }
}
