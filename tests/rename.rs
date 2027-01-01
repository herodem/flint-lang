//! `flint rename`: a new name in the whole project (F2 in an editor).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Writes the files into a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("flint_rename_{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    for (name, text) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

/// The answer of `flint rename` in `file` at the text `at` (the cursor stands at the `|` in it).
fn ask(dir: &Path, file: &str, at: &str, to: Option<&str>, unsaved: &[(&str, &str)]) -> String {
    ask_text(dir, file, &std::fs::read_to_string(dir.join(file)).unwrap(), at, to, unsaved)
}

fn ask_text(dir: &Path, file: &str, src: &str, at: &str, to: Option<&str>, unsaved: &[(&str, &str)]) -> String {
    let pos = src.find(&at.replace('|', "")).expect("the place is in the file") + at.find('|').unwrap();
    let line = src[..pos].matches('\n').count();
    let col = pos - src[..pos].rfind('\n').map_or(0, |i| i + 1);
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint"));
    c.args(["rename", "--path", dir.join(file).to_str().unwrap(), "--line", &line.to_string(), "--col", &col.to_string()]);
    let mut input = String::new();
    for (f, text) in unsaved {
        c.arg(format!("--unsaved={}:{}", text.len(), dir.join(f).display()));
        input += text;
    }
    c.args(to.map(|t| format!("--to={t}"))).arg("-");
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all((input + src).as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn number(s: &str, key: &str) -> usize {
    s.split(key).nth(1).unwrap().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap()
}

/// The files with the changes made: `(name, text)`; the changes marked as not sure are left out.
fn renamed(files: &[(&str, &str)], file: &str, at: &str, to: &str) -> Vec<(String, String)> {
    let dir = project(files);
    let out = ask(&dir, file, at, Some(to), &[]);
    assert!(out.starts_with("{\"edits\":["), "{out}");
    let mut texts: Vec<(String, String)> = files.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
    // (from the end, so that the places before stay)
    for e in out.split("{\"file\":").skip(1).collect::<Vec<_>>().into_iter().rev().filter(|e| e.contains("\"sure\":true")) {
        let path = e[1..].split('"').next().unwrap().replace("\\\\", "/");
        let (_, text) = texts.iter_mut().find(|(n, _)| path.ends_with(&format!("/{n}"))).expect("a file of the project");
        let (start, end) = e.split_once("\"end\"").unwrap();
        let line_at: usize = text.split_inclusive('\n').take(number(start, "\"line\":")).map(str::len).sum();
        let new = e.split("\"text\":\"").nth(1).unwrap().split('"').next().unwrap();
        text.replace_range(line_at + number(start, "\"col\":")..line_at + number(end, "\"col\":"), new);
    }
    texts
}

/// Renames in one file and compares the result: `expected` is the file with `NEW` as the new name.
fn check(src: &str, at: &str, expected: &str) {
    let ok = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(project(&[("prog.fl", src)]).join("prog.fl")).output().unwrap();
    assert!(ok.status.success() || src.contains("i32 x = \"a\""), "{}", String::from_utf8_lossy(&ok.stderr));
    let out = renamed(&[("prog.fl", src)], "prog.fl", at, "NEW");
    assert_eq!(out[0].1, expected);
}

fn error(files: &[(&str, &str)], file: &str, at: &str, to: &str) -> String {
    let out = ask(&project(files), file, at, Some(to), &[]);
    assert!(out.starts_with("{\"error\":"), "{out}");
    out
}

const SHAPES: &str = "\
/// area in a comment stays
pub trait Shape {
    f64 fn area(this);
    f64 fn twice(this) { return this.area() * 2.0; }
}
pub struct Sq { pub f64 side; }
impl Shape for Sq {
    f64 fn area(this) { return this.side * this.side; }
}
pub f64 fn total<T>(T s) where T : Shape { return s.area() + s.twice(); }
";
const MAIN: &str = "\
use shapes::{Shape, Sq as Square};
use shapes;
struct Dot { i32 size; }
struct Tag { i32 area; }
impl Shape for Dot { f64 fn area(this) { return 0.0; } }
void fn main() {
    d := own Dot { size = 1 };
    t := own Tag { area = 1 };
    s := own Square { side = 2.0 };
    println(\"area {0} {1} {2}\", d.area(), t.area, shapes::total(s));
    p := own shapes::Sq { side = 1.0 };
    println(\"{0}\", p.area());
}
";
const TEST: &str = "use shapes::Sq;\n#[test]\nvoid fn areaIsRight() { s := own Sq { side = 2.0 }; assert(s.area() == 4.0); }\n";
const FILES: &[(&str, &str)] = &[("main.fl", MAIN), ("shapes.fl", SHAPES), ("tests/area.fl", TEST)];

#[test]
fn a_method_of_a_trait_in_the_whole_project() {
    // From the trait, from an `impl` and from a call: the same changes.
    for (file, at) in [("shapes.fl", "f64 fn a|rea(this);"), ("main.fl", "fn area|(this)"), ("main.fl", "d.|area(), ")] {
        let out = renamed(FILES, file, at, "surface");
        assert_eq!(out[1].1, SHAPES.replace("fn area", "fn surface").replace(".area()", ".surface()"));
        // The field `area`, the texts and the comments stay.
        assert_eq!(out[0].1, MAIN.replace("fn area", "fn surface").replace(".area()", ".surface()"));
        assert_eq!(out[2].1, TEST.replace(".area()", ".surface()"));
    }
}

#[test]
fn a_type_and_its_other_name() {
    let out = renamed(FILES, "shapes.fl", "struct |Sq", "Quad");
    assert_eq!(out[1].1, SHAPES.replace("Sq", "Quad"));
    assert_eq!(out[0].1, MAIN.replace("{Shape, Sq as", "{Shape, Quad as").replace("shapes::Sq", "shapes::Quad"));
    assert_eq!(out[2].1, TEST.replace("Sq", "Quad"));
    // `Sq as Square`: only the name of this file.
    let out = renamed(FILES, "main.fl", "s := own Squ|are", "Box4");
    assert_eq!(out[0].1, MAIN.replace("Square", "Box4"));
    assert_eq!(out[1].1, SHAPES);
}

#[test]
fn a_field_is_not_the_method_of_the_same_name() {
    let out = renamed(FILES, "main.fl", "i32 are|a;", "level");
    assert_eq!(out[0].1, MAIN.replace("i32 area;", "i32 level;").replace("{ area =", "{ level =").replace("t.area,", "t.level,"));
    assert_eq!(out[1].1, SHAPES);
}

#[test]
fn a_local_variable_and_others_of_its_name() {
    let src = "i32 fn f(i32 n) { return n; }\nvoid fn main() {\n    { n := 5; println(\"{0}\", n); }\n    n := 1;\n    println(\"{0}\", f(n));\n}\n";
    check(src, "    |n := 1", &src.replace("    n := 1", "    NEW := 1").replace("f(n)", "f(NEW)"));
    check(src, "(i32 n|)", &src.replace("i32 n)", "i32 NEW)").replace("return n", "return NEW"));
}

#[test]
fn fields_of_variants_with_the_names_in_patterns() {
    // A pattern has no way to call a field something else, so its variable goes along.
    let src = "enum S { Dot, Rect { i32 w, i32 h } }\nvoid fn main() {\n    s := own S::Rect { w = 1, h = 2 };\n    match (s) { Rect { w, h } => { println(\"{0}\", w + h); } _ => { } }\n}\n";
    let new = src.replace("i32 w,", "i32 NEW,").replace("{ w = 1", "{ NEW = 1").replace("{ w, h }", "{ NEW, h }").replace("w + h", "NEW + h");
    check(src, "i32 |w,", &new);
    check(src, "|w + h", &new);
}

#[test]
fn variants_constants_types_and_parameters() {
    let src = "type Num = i32;\ntrait HasMax { const Num MAX; type Out; }\nstruct P { Num v; }\nimpl HasMax for P { const Num MAX = 3; type Out = Num; }\nenum K { One, Two(Num) }\n\
        Num fn max<T, usize N>(T[N] a) where T : HasMax { return T::MAX + (i32)N; }\nvoid fn main() {\n    i32[P::MAX] a = [0; 3];\n    ps := own [P { v = 1 }];\n    k := own K::Two(1);\n    match (k) { K::One => { } Two(n) => { println(\"{0} {1}\", n, a.len); } }\n    println(\"{0}\", max(ps));\n}\n";
    check(src, "type N|um", &src.replace("Num", "NEW"));
    check(src, "T::|MAX", &src.replace("MAX", "NEW"));
    check(src, "usize |N>", &src.replace("usize N>", "usize NEW>").replace("T[N]", "T[NEW]").replace("(i32)N", "(i32)NEW"));
    check(src, " Tw|o(n)", &src.replace("Two", "NEW"));
    check(src, "type O|ut;", &src.replace("Out", "NEW"));
}

#[test]
fn a_constant_in_the_arguments_of_a_type() {
    let src = "use std::heapless;\nconst usize MAX = 3;\nvoid fn main() {\n    mut l := own heapless::List<u8, { MAX * 2 }>::new();\n    println(\"{0}\", l.len());\n}\n";
    check(src, "usize |MAX", &src.replace("MAX", "NEW"));
}

#[test]
fn a_name_that_is_taken_is_reported() {
    let src = "i32 fn other() { return 1; }\nvoid fn main() {\n    a := 1;\n    b := 2;\n    { b2 := a; println(\"{0} {1}\", b2, b + a); }\n    println(\"{0}\", other());\n}\n";
    let files = &[("prog.fl", src)][..];
    // The inner `b2` would be declared twice.
    let e = error(files, "prog.fl", "    |b := 2", "b2");
    assert!(e.contains("`b` cannot be renamed to `b2`") && e.contains("prog.fl:5"), "{e}");
    let e = error(files, "prog.fl", "fn |other", "main");
    assert!(e.contains("cannot be renamed to `main`"), "{e}");
    // A variable called like the function that is used behind it: no mistake, but another meaning.
    let hides = "i32 fn one() { return 1; }\nvoid fn main() {\n    k := i32 fn() => 2;\n    println(\"{0} {1}\", k(), one());\n}\n";
    let e = error(&[("prog.fl", hides)], "prog.fl", "    |k :=", "one");
    assert!(e.contains("`k` cannot be renamed to `one`") && e.contains("prog.fl:"), "{e}");
    for bad in ["1a", "a b", "struct", "_", "", "a.b"] {
        let e = error(files, "prog.fl", "    |b := 2", bad);
        assert!(e.contains("cannot be a name"), "{bad}: {e}");
    }
}

#[test]
fn names_that_must_stay() {
    let src = "extern \"C\" i32 fn abs(i32 x);\nstruct P { i32 a; }\nimpl Printable for P {\n    void fn write(this, mut Writer out) { out.write(\"p\"); }\n}\n\
        void fn main() {\n    s := own String::from(\"a\");\n    unsafe { println(\"{0} {1}\", s.len(), abs(-1)); }\n}\n";
    let files = &[("prog.fl", src)][..];
    for (at, why) in [
        ("fn |main", "starts with the function `main`"),
        ("fn |abs", "C library"),
        ("fn |write", "standard library"),
        ("s.|len", "standard library"),
    ] {
        let e = error(files, "prog.fl", at, "other");
        assert!(e.contains(why), "{at}: {e}");
    }
    let dir = project(files);
    for at in ["st|ruct P", "\"|p\"", "i|32 a"] {
        let e = ask(&dir, "prog.fl", at, None, &[]);
        assert!(e.contains("error"), "{at}: {e}");
    }
    let e = error(FILES, "main.fl", "|shapes::total", "x");
    assert!(e.contains("is a module"), "{e}");
}

#[test]
fn only_asking() {
    let out = ask(&project(FILES), "main.fl", "shapes::S|q {", None, &[]);
    assert_eq!(out, "{\"range\":{\"start\":{\"line\":10,\"col\":21},\"end\":{\"line\":10,\"col\":23}},\"name\":\"Sq\"}");
}

#[test]
fn files_that_are_not_saved() {
    let dir = project(FILES);
    let open = format!("// a new line, žluťoučký\n{MAIN}");
    let out = ask(&dir, "shapes.fl", "pub f64 fn tot|al", Some("sum"), &[("main.fl", &open)]);
    // `shapes::total` is one line lower than on the disk.
    assert!(out.contains("\"start\":{\"line\":10,\"col\":58}"), "{out}");
}

#[test]
fn a_program_with_mistakes() {
    // A wrong type elsewhere does not matter, a file that cannot be read does.
    let src = "i32 fn f(i32 n) { return n; }\nvoid fn main() {\n    i32 x = \"a\";\n    println(\"{0}\", f(1));\n}\n";
    check(src, "fn |f(", &src.replace("fn f(", "fn NEW(").replace("f(1)", "NEW(1)"));
    let e = error(&[("prog.fl", "i32 fn f(i32 n) { return n; }\nvoid fn main() { f(; }\n")], "prog.fl", "fn |f(", "g");
    assert!(e.contains("must be fixed first") && e.contains("prog.fl:2"), "{e}");
}

/// Code that `#[cfg(...)]` leaves out now is in the program under another setting.
#[test]
fn code_that_is_left_out() {
    let src = "#[cfg(windows)] i32 fn size(i32 a) { return a; }\n#[cfg(not(windows))] i32 fn size(i32 a) { return a + 1; }\n#[cfg(targetOs = \"none\")] void fn chip() { size(1); #[cfg(targetArch = \"arm\")] size(2); }\n#[cfg(test)] use std::heap::{List};\n#[test] void fn works() { #[cfg(test)] assertEq(size(0), 1); }\nvoid fn main() { a := size(1); #[cfg(windows)] println(\"{0}\", a); }\n";
    // From either declaration, from the call and from code that is left out.
    std::thread::scope(|s| {
        for at in ["windows)] i32 fn |size", "not(windows))] i32 fn |size", "a := |size", "\"arm\")] |size"] {
            s.spawn(move || check(src, at, &src.replace("size", "NEW")));
        }
    });
    // A variable that only one of the systems reads.
    check(src, "main() { |a", &src.replace("a := size", "NEW := size").replace("\"{0}\", a)", "\"{0}\", NEW)"));
    // A new name that is taken only on another system.
    let out = error(&[("prog.fl", "i32 fn size() { return 1; }\n#[cfg(targetOs = \"none\")] i32 fn count() { return size(); }\nvoid fn main() { size(); }\n")], "prog.fl", "fn |size", "count");
    assert!(out.contains("count"), "{out}");
}

/// Modules that only a `use` that is left out leads to, and a name given by `as`.
#[test]
fn modules_that_are_left_out() {
    let main = "#[cfg(windows)] use win::open;\n#[cfg(unix)] use nix::open;\nuse base::limit as most;\nvoid fn main() { open(most()); }\n#[cfg(targetOs = \"none\")] void fn chip() { most(); }\n";
    let win = "use base::limit;\npub void fn open(i32 a) { limit(); }\n";
    let files = [("main.fl", main), ("win.fl", win), ("nix.fl", "pub void fn open(i32 a) { }\n"), ("base.fl", "pub i32 fn limit() { return 1; }\n")];
    let all = |file: &str, at: &str, old: &str| {
        for (name, text) in renamed(&files, file, at, "NEW") {
            assert!(!text.contains(old), "{name}: {text}");
        }
    };
    all("main.fl", "{ |open", "open");
    all("nix.fl", "fn |open", "open");
    all("win.fl", "fn |open", "open");
    all("base.fl", "fn |limit", "limit");
    let out = renamed(&files, "main.fl", "open(|most", "NEW");
    assert_eq!(out[0].1, main.replace("most", "NEW"));
}

/// What cannot be compiled under any setting is only offered.
#[test]
fn code_that_is_never_there_is_only_offered() {
    let src = "i32 fn size() { return 1; }\n#[cfg(false)] void fn other() { size(); }\nvoid fn main() { println(\"{0}\", size()); }\n";
    let out = ask(&project(&[("prog.fl", src)]), "prog.fl", "fn |size", Some("count"), &[]);
    assert_eq!((out.matches("\"sure\":true").count(), out.matches("\"sure\":false").count()), (2, 1), "{out}");
}
