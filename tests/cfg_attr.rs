//! Tests of the attribute `#[cfg(...)]`, which leaves out a part of a program (Rust's
//! `#[cfg(...)]`). The conditions themselves: tests/cfg.rs.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_cfg_attr_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in files {
        std::fs::write(dir.join(name), src).unwrap();
    }
    dir
}

/// (success, stdout, stderr), without colors.
fn flint(args: &[&str], dir: &Path) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).current_dir(dir).output().unwrap();
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = s.split('\u{1b}');
        let mut out = parts.next().unwrap_or("").to_string();
        parts.for_each(|p| out.push_str(p.split_once('m').map_or("", |x| x.1)));
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn check(src: &str) -> (bool, String) {
    let (ok, _, err) = flint(&["check", "main.fl"], &project(&[("main.fl", src)]));
    (ok, err)
}

/// The target of the program: `[target]` of `flint.toml`.
fn target(triple: &str) -> String {
    format!("[target]\ntriple = \"{triple}\"\n")
}

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

/// Everywhere an attribute can stand in Rust: the part with `missing` is not looked at.
#[test]
fn all_places() {
    let src = r#"#[cfg(false)]
use nowhere::Missing;
use std::heap::{List};
#[cfg(any())]
use c "missing.h";

#[cfg(true)]
i32 fn one() { return 1; }
#[cfg(not(true))]
i32 fn one() { return missing; }

#[cfg(false)]
const i32 MAX = missing();
#[cfg(all())]
const i32 MAX = 7;
#[cfg(false)]
static Missing[2] TABLE = [Missing { a = 1 }, Missing { a = 2 }];
#[cfg(false)]
type Row = Missing;
#[cfg(false)]
compileError("not for this system");
#[cfg(false)]
const string TEXT = includeStr("missing.txt");
#[cfg(false)]
extern "C" { i32 fn one(); }
#[cfg(false)]
i32 fn(i32) fn adder(i32 a) { return missing; }
#[cfg(false)]
extern "C" i32 fn two(...);

#[cfg(false)]
copy enum Color { Red, Green } = Green;
enum Color {
    Red,
    #[cfg(false)]
    Green(Missing, i32),
    #[cfg(false)] Blue { Missing a, i32 b },
    #[cfg(true)] Gray { #[cfg(false)] Missing a, i32 level },
}

struct Point {
    i32 x;
    #[cfg(false)]
    pub Missing<i32, u8> y;
    #[cfg(true)]
    i32 z;
}

trait Shape {
    #[cfg(false)]
    Missing fn area(this);
    i32 fn sides(this);
}

impl Shape for Point {
    #[cfg(false)]
    Missing fn area(this) { return 1; }
    #[cfg(true)]
    i32 fn sides(this) { return this.x + this.z; }
}

#[cfg(false)]
impl Shape for Missing { i32 fn sides(this) { return 1; } }

T fn pick<T, #[cfg(false)] U>(T a, #[cfg(false)] Missing<T, U> b) { return a; }
i32 fn sum(#[cfg(false)] Missing a, i32 b, i32 c, #[cfg(false)] Missing d) { return b + c; }

void fn main() {
    #[cfg(false)]
    i32 a = missing;
    #[cfg(true)]
    mut i32 a = 5;
    #[cfg(false)] a = Missing { x = 1 }.x;
    #[cfg(false)] { missing(); }
    #[cfg(false)] if (a > 1) { missing(); } else if (a > 2) { missing(); } else { missing(); }
    #[cfg(false)] while (missing) { }
    #[cfg(false)] for (i32 i = 0; i < 3; i += 1) { missing(); }
    #[cfg(false)] do { missing(); } while (true);
    #[cfg(false)] match (a) { Missing(x) => { } _ => { } }
    #[cfg(false)] unsafe { missing(); }
    #[cfg(false)] return missing;
    #[cfg(true)] { println("block"); }
    #[cfg(false)]
    i32 fn inside() { return missing; }
    #[cfg(true)]
    i32 fn inside() { return 3; }
    #[cfg(false)] i32 fn(i32) g = missing;
    #[cfg(false)] g := i32 fn(Missing x) => { return missing; };
    g := i32 fn(#[cfg(false)] Missing x) => { #[cfg(false)] missing(); return 1; };
    a -= g() - 1;
    p := own Point { x = 1, #[cfg(false)] y = missing, #[cfg(true)] z = 2 };
    list := [1, #[cfg(false)] missing, 2, #[cfg(false)] missing];
    pair := (#[cfg(false)] missing(1, 2), 8, 9);
    c := own Color::Gray { level = 4 };
    match (c) {
        #[cfg(false)] Green(x, y) => { missing(); }
        #[cfg(false)] Blue => missing(1, 2),
        #[cfg(true)] Gray { level } => println("gray {0}", level),
        Red => { }
    }
    println("{0} {1} {2} {3} {4}", one(), MAX, a, inside(), p.sides());
    println("{0} {1} {2} {3}", list.len, pair.1, pick(6), sum(#[cfg(false)] missing<3, 4>(1), 1, 2, #[cfg(false)] missing));
}
"#;
    let dir = project(&[("main.fl", src)]);
    for args in [&["run", "--interp", "main.fl"][..], &["run", "main.fl"]] {
        let (ok, out, err) = flint(args, &dir);
        assert!(ok, "{err}");
        assert_eq!(out, "block\ngray 4\n1 7 5 3 3\n2 9 6 3\n");
        assert!(!err.contains("runs in the interpreter") || err.contains("clang was not found"), "{err}");
    }
}

/// Which of two functions is taken depends on the target of the build.
#[test]
fn targets() {
    let main = r#"use files::open;
void fn main() { const { if (open() != WANTED) { panic("wrong one"); } } }
#[cfg(windows)] const i32 WANTED = 1;
#[cfg(all(unix, targetPointerWidth = "64"))] const i32 WANTED = 2;
#[cfg(targetOs = "none")] const i32 WANTED = 3;
"#;
    // Several attributes: all conditions must hold, and the order does not matter.
    let files = r#"#[cfg(windows)] pub const i32 fn open() { return 1; }
#[cfg(unix)] #[trackCaller] #[cfg(targetPointerWidth = "64")] pub const i32 fn open() { return 2; }
#[trackCaller] #[cfg(targetOs = "none")] pub const i32 fn open() { return 3; }
#[cfg(windows)] #[cfg(unix)] pub const i32 fn open() { return missing; }
"#;
    for t in [LINUX, WINDOWS, "aarch64-unknown-none"] {
        let dir = project(&[("main.fl", main), ("files.fl", files), ("flint.toml", &target(t))]);
        let (ok, _, err) = flint(&["check", "main.fl"], &dir);
        assert!(ok, "{t}: {err}");
    }
}

/// `use` that is left out loads nothing; `pub use` passes nothing on; a whole file.
#[test]
fn modules() {
    let main = "#[cfg(windows)] use win::handle;\n#[cfg(not(windows))] use other::handle;\nuse all::name;\nvoid fn main() { println(\"{0} {1}\", handle(), name()); }\n";
    let win = "#![cfg(windows)]\nuse c \"windows.h\";\npub i32 fn handle() { return 1; }\n";
    let other = "#![cfg(not(windows))]\npub i32 fn handle() { return 2; }\n";
    let all = "#[cfg(windows)] pub use win::handle as name;\n#[cfg(unix)] pub use other::handle as name;\n";
    let dir = project(&[("main.fl", main), ("win.fl", win), ("other.fl", other), ("all.fl", all), ("flint.toml", &target(LINUX))]);
    let (ok, _, err) = flint(&["check", "main.fl"], &dir);
    assert!(ok, "{err}");
    // A file that is left out is empty.
    let dir = project(&[("main.fl", "use win::handle;\nvoid fn main() { handle(); }\n"), ("win.fl", win), ("flint.toml", &target(LINUX))]);
    let (ok, _, err) = flint(&["check", "main.fl"], &dir);
    assert!(!ok && err.contains("handle") && !err.contains("windows.h"), "{err}");
}

/// Generators see only what stays, and may write `#[cfg(...)]` into their code.
#[test]
fn derives() {
    let gen = r#"use std::procMacro::{TokenStream, parseStruct};
#[deriveMacro(Count)]
pub own TokenStream fn count(TokenStream input) {
    s := own parseStruct(input).unwrap();
    name := own s.name.copy();
    n := s.fields.len();
    return quote {
        impl #(name) {
            #[cfg(false)] pub i32 fn count() { return missing; }
            #[cfg(true)] pub usize fn count() { return #(n); }
        }
    };
}
"#;
    let main = r#"use gen::Count;
#[derive(Count)]
struct A { i32 a; #[cfg(false)] Missing b; #[cfg(true)] i32 c; }
#[cfg(false)]
#[derive(Missing)]
struct B { #[missing(rename = "x")] i32 a; }
#[derive(Debug)] #[cfg(true)]
struct C { i32 a; #[cfg(false)] i32 b; }
void fn main() { println("{0} {1:?}", A::count(), C { a = 1 }); }
"#;
    let (ok, out, err) = flint(&["run", "--interp", "main.fl"], &project(&[("main.fl", main), ("gen.fl", gen)]));
    assert!(ok, "{err}");
    assert_eq!(out, "2 C { a = 1 }\n");
}

#[test]
fn mistakes() {
    let bad = |src: &str, wanted: &str| {
        let (ok, err) = check(src);
        assert!(!ok && err.contains(wanted), "{src}: {err}");
        assert!(err.contains("1 error(s) found"), "{src}: {err}");
    };
    let here = "`#[cfg(...)]` cannot be written here";
    bad("#[cfg] void fn f() { }\nvoid fn main() { }\n", "needs a condition in parentheses");
    bad("#[cfg(unix, windows)] void fn f() { }\nvoid fn main() { }\n", "`cfg` needs one condition");
    bad("#[cfg(\"unix\")] void fn f() { }\nvoid fn main() { }\n", "`cfg` needs a condition");
    bad("#[cfg(foo)] void fn f() { }\nvoid fn main() { }\n", "`cfg` does not know `foo`");
    // The same places are wrong whether the condition holds or not.
    for c in ["true", "false"] {
        bad(&format!("void fn main() {{ x := #[cfg({c})] 5; }}\n"), here);
        bad(&format!("void fn main() {{ x := (#[cfg({c})] 5); }}\n"), here);
        bad(&format!("void fn main() {{ if (#[cfg({c})] true) {{ }} }}\n"), here);
        bad(&format!("use std::heap::{{#[cfg({c})] List}};\nvoid fn main() {{ }}\n"), here);
        bad(&format!("void fn main() {{ if (true) {{ }} #[cfg({c})] else {{ }} }}\n"), "there is nothing after");
        bad(&format!("void fn main() {{ #[cfg({c})] }}\n"), "there is nothing after");
    }
    // What is missing now is said as always.
    let (ok, err) = check("#[cfg(false)] void fn f() { }\nvoid fn main() { f(); }\n");
    assert!(!ok && err.contains("`f`"), "{err}");
}

/// As in Rust, what is left out must be written correctly, but nothing in it is looked up.
#[test]
fn left_out_is_still_read() {
    let (ok, err) = check("#[cfg(false)]\nvoid fn f() {\n    i32 = ;\n}\nvoid fn main() { }\n");
    assert!(!ok && err.contains("main.fl:3:"), "{err}");
    let (ok, err) = check("#[cfg(false)]\nuse a b;\nvoid fn main() { }\n");
    assert!(!ok, "{err}");
    // Types of files that are not read, attributes and conditions nobody knows.
    let src = r#"#[cfg(false)] use nowhere::{Table, Kind};
#[cfg(false)] use nowhere::files;
#[cfg(false)]
#[whatever(a, b = 3)]
void fn f() {
    t := Table<i32, u8>::new();
    k := Kind::Big(1, 2);
    s := Kind::Small { a = 1 };
    x := files::Reader<u8>::open(files::NAME)[3];
    #[cfg(foo)] g();
    y := t as Kind;
    match (k) { Kind::Big(a, b) => { } Small { a } => a, }
    list := [Kind::Big(1, 2); 3];
    t.next<Table<i32, u8>>();
}
void fn main() { }
"#;
    let (ok, err) = check(src);
    assert!(ok && err.is_empty(), "{err}");
}

/// `#[cfg(test)]`: in the program only with its tests. `check` looks at both programs.
#[test]
fn tests() {
    let src = r#"#[cfg(test)] use std::heap::{List as Many};
i32 fn twice(i32 a) { return a * HELP; }
#[cfg(not(test))] const i32 HELP = 2;
#[cfg(test)] const i32 HELP = 2;
#[cfg(test)] i32 fn four() { return 4; }
#[test] void fn works() { mut Many<i32> l = own Many::new(); l.push(2); assertEq(twice(l[0]), four()); }
void fn main() { println("{0}", twice(4)); }
"#;
    let dir = project(&[("main.fl", src)]);
    let (ok, out, err) = flint(&["run", "--interp", "main.fl"], &dir);
    // (without the condition, `run` warns about the `use`)
    assert!(ok && out == "8\n" && err.is_empty(), "{out}{err}");
    let plain = src.replacen("#[cfg(test)] ", "", 1);
    let (_, _, err) = flint(&["run", "--interp", "main.fl"], &project(&[("main.fl", &plain)]));
    assert!(err.contains("unused `use`"), "{err}");
    let (ok, out, err) = flint(&["test", "--interp", "main.fl"], &dir);
    assert!(ok && out.contains("1 passed"), "{out}{err}");
    let (ok, _, err) = flint(&["check", "main.fl"], &dir);
    assert!(ok && err.is_empty(), "{err}");
    // A mistake in only one of the two programs, and one in both (which is told once).
    let src = "#[cfg(test)] void fn a() { i32 x = \"a\"; }\n#[cfg(not(test))] void fn b() { i32 x = \"b\"; }\nvoid fn main() { i32 x = \"c\"; }\n";
    let dir = project(&[("main.fl", src)]);
    let (ok, _, err) = flint(&["check", "main.fl"], &dir);
    assert!(!ok && err.contains("3 error(s) found"), "{err}");
    let (_, out, _) = flint(&["check", "--json", "main.fl"], &dir);
    assert_eq!(out.matches("\"severity\":\"error\"").count(), 3, "{out}");
    let (_, _, err) = flint(&["run", "--interp", "main.fl"], &dir);
    assert!(err.contains("2 error(s) found"), "{err}");
}

/// The answer of `flint def | refs | complete` at the place of `|` in the first file.
fn ask(command: &str, files: &[(&str, &str)]) -> String {
    let at = files[0].1.find('|').unwrap();
    let before = &files[0].1[..at];
    let (line, col) = (before.matches('\n').count(), at - before.rfind('\n').map_or(0, |i| i + 1));
    let text = files[0].1.replacen('|', "", 1);
    let mut all = files.to_vec();
    all[0].1 = &text;
    let dir = project(&all);
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args([command, "--path", files[0].0, "--line", &line.to_string(), "--col", &col.to_string(), "-"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

/// The lines (from 1) of the places in an answer, `file:line`.
fn lines(answer: &str) -> Vec<String> {
    let mut out: Vec<String> = answer
        .split("\"file\":\"")
        .skip(1)
        .map(|p| {
            let file = p.split('"').next().unwrap().rsplit(['/', '\\']).next().unwrap();
            let line: usize = p.split("\"line\":").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
            format!("{file}:{}", line + 1)
        })
        .collect();
    out.sort();
    out
}

const BOTH: &str = "#[cfg(windows)]\ni32 fn open(i32 size) { return size; }\n#[cfg(not(windows))]\ni32 fn open(i32 size) { return size; }\n#[cfg(test)]\nvoid fn help() { open(1); }\n#[cfg(targetOs = \"none\")]\nvoid fn chip() { open(1); }\nvoid fn main() { open(2); }\n";

#[test]
fn editor_definitions_and_uses() {
    let with = |old: &str, new: &str| BOTH.replacen(old, new, 1);
    // The cursor in either function: both are the same name.
    for src in [with("open(i32", "op|en(i32"), with("open(2", "op|en(2"), with("void fn chip() { op", "void fn chip() { op|")] {
        assert_eq!(lines(&ask("refs", &[("main.fl", &src)])), ["main.fl:2", "main.fl:4", "main.fl:6", "main.fl:8", "main.fl:9"], "{src}");
    }
    // A variable stays in its function.
    assert_eq!(lines(&ask("refs", &[("main.fl", &with("return size", "return si|ze"))])), ["main.fl:2", "main.fl:2"]);
    let (first, rest) = BOTH.split_once("#[cfg(not").unwrap();
    let second = format!("{first}#[cfg(not{}", rest.replacen("return size", "return si|ze", 1));
    assert_eq!(lines(&ask("def", &[("main.fl", &second)])), ["main.fl:4"]);
    assert_eq!(lines(&ask("def", &[("main.fl", &with("return size", "return si|ze"))])), ["main.fl:2"]);
    // A file that only a `use` that is left out leads to.
    let part = "pub i32 fn siz|e() { return 1; }\n#[cfg(targetArch = \"xtensa\")] i32 fn half() { return size() / 2; }\n";
    let main = "#[cfg(targetOs = \"espidf\")] use part::size;\nvoid fn main() { #[cfg(targetOs = \"espidf\")] size(); }\n";
    assert_eq!(lines(&ask("refs", &[("part.fl", part), ("main.fl", main)])), ["main.fl:1", "main.fl:2", "part.fl:1", "part.fl:2"]);
}

#[test]
fn editor_completion() {
    let src = "struct Point { i32 left; }\n#[cfg(targetOs = \"espidf\")]\nstruct Pin { i32 number; }\n#[cfg(targetOs = \"espidf\")]\nvoid fn on(Pin p) { p.| }\n#[cfg(not(targetOs = \"espidf\"))]\nvoid fn on(Point p) { }\nvoid fn main() { }\n";
    let out = ask("complete", &[("main.fl", src)]);
    assert!(out.contains("\"number\""), "{out}");
    // Inside a function that is there, in a block that is not.
    let src = "struct Point { i32 left; }\nvoid fn main() {\n    p := Point { left = 1 };\n    #[cfg(false)] { }\n    #[cfg(not(test))]\n    {\n        p.|\n    }\n}\n";
    let out = ask("complete", &[("main.fl", src)]);
    assert!(out.contains("\"left\""), "{out}");
}

#[test]
fn formatted() {
    let src = "#[cfg( all(unix,not( targetOs=\"macos\")) )]\ni32 fn f( #[cfg(windows)]i32 a,i32 b) {\n  #[cfg(test)]\n  g( );\n    #[cfg(false)]  g();\n}\n";
    let dir = project(&[("main.fl", src)]);
    let (ok, _, err) = flint(&["fmt", "main.fl"], &dir);
    assert!(ok, "{err}");
    let out = std::fs::read_to_string(dir.join("main.fl")).unwrap().replace("\r\n", "\n");
    assert_eq!(out, "#[cfg(all(unix, not(targetOs = \"macos\")))]\ni32 fn f(#[cfg(windows)] i32 a, i32 b) {\n    #[cfg(test)]\n    g();\n    #[cfg(false)] g();\n}\n");
}
