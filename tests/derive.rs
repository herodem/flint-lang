//! `#[derive(...)]` with generators in Flint: `#[deriveMacro(...)]`, `std::procMacro`, `quote`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_derive_test_{}_{n}", std::process::id()));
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

const SHAPES: &str = r#"pub trait Describe { own String fn describe(this); }
impl Describe for i32 { own String fn describe(this) { return "i32 " + this.toString(); } }
impl Describe for String { own String fn describe(this) { return "text " + this.copy(); } }
"#;

const GENERATOR: &str = r#"use std::procMacro::{TokenStream, Error, Item, parseItem};

#[deriveMacro(Describe, attributes(describe))]
pub own TokenStream fn deriveDescribe(TokenStream input) {
    match (expand(input)) {
        Ok(t) => { return t; }
        Err(e) => { return e.toCompileError(); }
    }
}

own Result<TokenStream, Error> fn expand(TokenStream input) {
    item := try parseItem(input);
    mut g := own item.generics().copy();
    g.addBound(quote { ::shapes::Describe });
    mut body := own TokenStream::new();
    match (item) {
        Struct(s) => {
            foreach (f in s.fields) {
                mut label := own f.name.asStr().toString();
                foreach (a in f.attributes) {
                    foreach (m in try a.metas()) {
                        if (m.name == "name") { label = try m.text(); }
                        else { return Err(own Error::new(m.name.span(), "unknown setting")); }
                    }
                }
                body.add(quote { out.append(#(label)); out.append("="); out.append(this.#(f.name).describe()); out.append(";"); });
            }
        }
        Enum(e) => { return Err(own Error::new(e.name.span(), "only structs can be described")); }
    }
    name := item.name();
    return Ok(own quote {
        impl #(g.params()) ::shapes::Describe for #(name) #(g.args()) #(g.wheres()) {
            own String fn describe(this) {
                mut out := own String::from(#(name.asStr()));
                out.append(": ");
                #(body)
                return out;
            }
        }
    });
}
"#;

#[test]
fn own_generator() {
    let main = r#"use shapes::Describe;
use gen::Describe;

#[derive(Describe)]
struct Point { i32 x; #[describe(name = "ypsilon")] pub i32 y; }

#[derive(Describe)]
struct Pair<A, B> where A : Clone { A a; B b; }

void fn main() {
    p := own Point { x = 1, y = 2 };
    println("{0}", p.describe());
    q := own Pair<Point, String> { a = own p.copy(), b = own String::from("hi") };
    println("{0}", q.describe());
}
"#;
    assert_eq!(run_files(&[("shapes.fl", SHAPES), ("gen.fl", GENERATOR), ("main.fl", main)]), r#"Point: x=i32 1;ypsilon=i32 2;
Pair: a=Point: x=i32 1;ypsilon=i32 2;;b=text hi;
"#);
}

#[test]
fn error_of_a_generator_points_to_its_token() {
    fails_files(&[("shapes.fl", SHAPES), ("gen.fl", GENERATOR), ("main.fl", r#"use shapes::Describe;
use gen::Describe;
#[derive(Describe)]
struct A { #[describe(nam = "a")] i32 x; }
#[derive(Describe)]
enum E { X }
void fn main() { }
"#)], &["unknown setting", "main.fl:4:23", "only structs can be described", "main.fl:6:6"]);
}

#[test]
fn panic_in_a_generator() {
    fails_files(&[("gen1.fl", r#"use std::heap::{String, List};
use std::procMacro::{TokenStream, parseStruct};
#[deriveMacro(Hello, attributes(hello))]
pub own TokenStream fn deriveHello(TokenStream input) {
    s := own parseStruct(input).unwrap();
    if (s.fields.len() == 0) { panic("no fields here"); }
    name := own s.name.copy();
    return quote { impl #(name) { i32 fn hello(this) { return this.x; } } };
}
"#), ("main.fl", r#"use gen1::Hello;
#[derive(Hello)]
struct A { }
void fn main() { }
"#)], &[r#"the generator of `Hello` failed: panic: no fields here"#, r#"main.fl:2:10"#, r#"it failed at"#, r#"gen1.fl:6:32"#]);
}

#[test]
fn wrong_type_in_the_made_code() {
    fails_files(&[("gen1.fl", r#"use std::heap::{String, List};
use std::procMacro::{TokenStream, parseStruct};
#[deriveMacro(Hello, attributes(hello))]
pub own TokenStream fn deriveHello(TokenStream input) {
    s := own parseStruct(input).unwrap();
    if (s.fields.len() == 0) { panic("no fields here"); }
    name := own s.name.copy();
    return quote { impl #(name) { i32 fn hello(this) { return this.x; } } };
}
"#), ("main.fl", r#"use gen1::Hello;
#[derive(Hello)]
struct A { i32 x; string y; }
#[derive(Hello)]
struct B { string x; }
void fn main() { a := own A { x = 5, y = "" }; println("{0}", a.hello()); }
"#)], &[r#"mismatched types (in the code of `#[derive(Hello)]`)"#, r#"main.fl:4:10"#]);
}

#[test]
fn unknown_attribute() {
    fails_files(&[("gen1.fl", r#"use std::heap::{String, List};
use std::procMacro::{TokenStream, parseStruct};
#[deriveMacro(Hello, attributes(hello))]
pub own TokenStream fn deriveHello(TokenStream input) {
    s := own parseStruct(input).unwrap();
    if (s.fields.len() == 0) { panic("no fields here"); }
    name := own s.name.copy();
    return quote { impl #(name) { i32 fn hello(this) { return this.x; } } };
}
"#), ("main.fl", r#"use gen1::Hello;
#[derive(Hello)]
struct A { #[helo(a)] i32 x; }
void fn main() { }
"#)], &[r#"unknown attribute `helo`"#, r#"`#[derive(Hello)]` knows `#[hello(...)]`"#]);
}

#[test]
fn unknown_generator() {
    fails_files(&[("main.fl", r#"#[derive(Nope)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"cannot find a generator for `Nope`"#]);
}

#[test]
fn generator_in_the_same_file() {
    fails_files(&[("main.fl", r#"use std::procMacro::{TokenStream};
#[deriveMacro(Own)]
pub own TokenStream fn deriveOwn(TokenStream input) { return quote { }; }
#[derive(Own)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"the generator of `Own` is in this file, so it cannot be used here"#]);
}

#[test]
fn generators_that_need_each_other() {
    fails_files(&[("gc1.fl", r#"use std::procMacro::{TokenStream};
use gc2::Two;
#[deriveMacro(One)]
pub own TokenStream fn deriveOne(TokenStream input) { return quote { }; }
#[derive(Two)]
struct A { i32 x; }
"#), ("gc2.fl", r#"use std::procMacro::{TokenStream};
use gc1::One;
#[deriveMacro(Two)]
pub own TokenStream fn deriveTwo(TokenStream input) { return quote { }; }
#[derive(One)]
struct A { i32 x; }
"#), ("main.fl", r#"use gc1::One;
#[derive(One)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"needs itself to be compiled first"#]);
}

#[test]
fn made_code_that_does_not_parse() {
    fails_files(&[("gen3.fl", r#"use std::procMacro::{TokenStream};
#[deriveMacro(Syn)]
pub own TokenStream fn deriveSyn(TokenStream input) { return quote { impl { } }; }
#[deriveMacro(Loop)]
pub own TokenStream fn deriveLoop(TokenStream input) { mut i32[2] a = [1, 2]; mut usize i = 5; a[i] = 3; return quote { }; }
#[deriveMacro(Str)]
pub own TokenStream fn deriveStr(TokenStream input) { return quote { compileError("this struct is not good"); }; }
"#), ("main.fl", r#"use gen3::Syn;
#[derive(Syn)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"(in the code of `#[derive(Syn)]`)"#, r#"main.fl:2:10"#]);
}

#[test]
fn index_out_of_bounds_in_a_generator() {
    fails_files(&[("gen3.fl", r#"use std::procMacro::{TokenStream};
#[deriveMacro(Syn)]
pub own TokenStream fn deriveSyn(TokenStream input) { return quote { impl { } }; }
#[deriveMacro(Loop)]
pub own TokenStream fn deriveLoop(TokenStream input) { mut i32[2] a = [1, 2]; mut usize i = 5; a[i] = 3; return quote { }; }
#[deriveMacro(Str)]
pub own TokenStream fn deriveStr(TokenStream input) { return quote { compileError("this struct is not good"); }; }
"#), ("main.fl", r#"use gen3::Loop;
#[derive(Loop)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"the generator of `Loop` failed: index 5 is out of bounds"#]);
}

#[test]
fn compile_error() {
    fails_files(&[("gen3.fl", r#"use std::procMacro::{TokenStream};
#[deriveMacro(Syn)]
pub own TokenStream fn deriveSyn(TokenStream input) { return quote { impl { } }; }
#[deriveMacro(Loop)]
pub own TokenStream fn deriveLoop(TokenStream input) { mut i32[2] a = [1, 2]; mut usize i = 5; a[i] = 3; return quote { }; }
#[deriveMacro(Str)]
pub own TokenStream fn deriveStr(TokenStream input) { return quote { compileError("this struct is not good"); }; }
"#), ("main.fl", r#"use gen3::Str;
#[derive(Str)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"this struct is not good"#, r#"main.fl:2:10"#]);
}

#[test]
fn wrong_form_of_a_generator() {
    fails_files(&[("gen.fl", r#"use std::procMacro::TokenStream;
#[deriveMacro(Bad)]
pub i32 fn deriveBad(TokenStream input) { return 1; }
"#), ("main.fl", r#"use gen::Bad;
#[derive(Bad)]
struct A { i32 x; }
void fn main() { }
"#)], &[r#"`#[deriveMacro(...)]` is written before a function that makes code"#, r#"pub own TokenStream fn deriveBad(TokenStream input)"#]);
}
