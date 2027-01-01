//! The warning about a `use` that nothing in the file needs (Rust's `unused_imports`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_unused_use_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// `flint check --json` of one file, in full.
fn json(dir: &Path, file: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(["check", "--json"]).arg(dir.join(file)).output().unwrap();
    assert!(out.status.success(), "a warning must not change the exit code:\n{}", String::from_utf8_lossy(&out.stdout));
    String::from_utf8(out.stdout).unwrap()
}

/// The names in the warnings, in their order.
fn names(json: &str) -> Vec<String> {
    let all: Vec<&str> = json.split("\"message\":\"").skip(1).map(|m| m.split("\",\"label\"").next().unwrap()).collect();
    all.iter().map(|m| m.strip_prefix("unused `use`: ").unwrap_or_else(|| panic!("another message: {m}")).replace('`', "").replace("\\\"", "'")).collect()
}

/// The unused names of `main.fl`.
fn unused(files: &[(&str, &str)]) -> Vec<String> {
    let dir = project(files);
    let r = names(&json(&dir, "main.fl"));
    let _ = std::fs::remove_dir_all(&dir);
    r
}

const SHAPES: &str = "
pub struct Dog { pub i32 n; }
impl Dog { pub own Dog fn new() { return Dog { n = 3 }; } }
pub trait Loud { i32 fn shout(this); const i32 LEVEL; own Self fn make(); }
impl Loud for Dog { i32 fn shout(this) { return this.n; } const i32 LEVEL = 7; own Dog fn make() { return Dog { n = 1 }; } }
pub trait Calm { i32 fn rest(this); }
impl Calm for Dog { i32 fn rest(this) { return 0; } }
pub i32 fn twice(i32 x) { return x * 2; }
pub const i32 MAX = 5;
pub enum Color { Red, Blue }
";

#[test]
fn names_and_modules() {
    let main = "
use std::fs;
use std::math;
use std::math as m;
use std::heap::{List, HashMap as Map, HashSet};
use shapes::{Dog, twice, MAX, Color};
use std::time::Duration;
void fn main() {
    l := own List<i32>::new();
    println(\"{0} {1}\", l.len(), math::max(1, 2));
}
";
    let all = "Dog, twice, MAX, Color";
    assert_eq!(unused(&[("main.fl", main), ("shapes.fl", SHAPES)]), ["std::fs", "std::math", "HashMap", "HashSet", all, "std::time::Duration"]);
}

#[test]
fn every_kind_of_use_counts() {
    // A type, a length, a pattern, a cast, a field, a constant, a `where`, a function value.
    let main = "
use shapes::{Dog, Loud, twice, MAX, Color};
use shapes as s;
struct Kennel { Dog d; }
i32 fn loud<T>(T x) where T : Loud { return x.shout(); }
i32 fn number(s::Color c) { return match (c) { Color::Red => 1, Color::Blue => 2 }; }
void fn main() {
    i32[MAX] a = [0; 5];
    f := twice;
    k := own Kennel { d = own Dog::new() };
    println(\"{0} {1} {2} {3}\", a.len, f(2), loud(k.d), number(s::Color::Red));
}
";
    assert_eq!(unused(&[("main.fl", main), ("shapes.fl", SHAPES)]), Vec::<String>::new());
}

#[test]
fn traits_are_used_by_their_methods() {
    let with = |body: &str| {
        let main = format!("use shapes::{{Dog, Loud, Calm}};\nvoid fn main() {{\n d := own Dog::new();\n {body} }}");
        unused(&[("main.fl", &main), ("shapes.fl", SHAPES)])
    };
    assert_eq!(with("println(\"{0}\", d.shout());"), ["Calm"]);
    assert_eq!(with("println(\"{0}\", d.rest());"), ["Loud"]);
    assert_eq!(with("println(\"{0}\", d.n);"), ["Loud", "Calm"]);
    assert_eq!(with("println(\"{0}\", d.rest() + Dog::LEVEL);"), Vec::<String>::new());
    assert_eq!(with("e := own Dog::make(); println(\"{0}\", d.rest() + e.n);"), Vec::<String>::new());
    // A method of the type itself with the name of a trait's method is not the trait's.
    let main = "
use shapes::Loud;
struct Cat { i32 n; }
impl Cat { i32 fn shout(this) { return this.n; } }
void fn main() { c := own Cat { n = 1 }; println(\"{0}\", c.shout()); }
";
    assert_eq!(unused(&[("main.fl", main), ("shapes.fl", SHAPES)]), ["shapes::Loud"]);
    // Through `Deref`, in a closure and in a generic function that nothing calls.
    let main = "
use std::heap::Box;
use shapes::{Dog, Loud, Calm};
i32 fn never<T>(T x) { d := own Dog::new(); return d.rest(); }
void fn main() {
    b := own Box::new(own Dog::new());
    f := i32 fn() => b.shout();
    println(\"{0}\", f());
}
";
    assert_eq!(unused(&[("main.fl", main), ("shapes.fl", SHAPES)]), Vec::<String>::new());
}

#[test]
fn star() {
    let main = |body: &str| format!("use shapes::*;\nuse std::math::*;\nvoid fn main() {{ {body} }}");
    let files = |m: &str| unused(&[("main.fl", m), ("shapes.fl", SHAPES)]);
    assert_eq!(files(&main("println(\"{0}\", max(1, 2));")), ["shapes::*"]);
    assert_eq!(files(&main("println(\"{0}\", twice(2));")), ["std::math::*"]);
}

#[test]
fn pub_use_is_for_others() {
    let geo = "pub use shapes::twice;\npub use shapes::*;\nuse shapes::MAX;\npub i32 fn one() { return 1; }";
    let dir = project(&[("main.fl", "use geo::{one, twice};\nvoid fn main() { println(\"{0}\", one() + twice(1)); }"), ("geo.fl", geo), ("shapes.fl", SHAPES)]);
    assert_eq!(names(&json(&dir, "geo.fl")), ["shapes::MAX"]);
    // The editor shows a warning in its own file, the command line all of them.
    assert_eq!(names(&json(&dir, "main.fl")), Vec::<String>::new());
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(dir.join("main.fl")).output().unwrap();
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Warning") && err.contains("unused `use`: `shapes::MAX`") && err.contains("geo.fl"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn place_and_severity() {
    let dir = project(&[("main.fl", "use std::heap::{List, HashMap as Map};\nuse std::fs;\nvoid fn main() { l := own List<i32>::new(); println(\"{0}\", l.len()); }")]);
    let j = json(&dir, "main.fl");
    assert_eq!(j.matches("\"severity\":\"warning\"").count(), 2, "{j}");
    assert!(j.contains("\"range\":{\"start\":{\"line\":0,\"col\":22},\"end\":{\"line\":0,\"col\":36}}"), "{j}");
    assert!(j.contains("\"range\":{\"start\":{\"line\":1,\"col\":0},\"end\":{\"line\":1,\"col\":11}}"), "{j}");
    let _ = std::fs::remove_dir_all(&dir);
}

const GENERATOR: &str = "
use std::procMacro::{TokenStream, parseStruct};
use std::math;
#[deriveMacro(Describe)]
pub own TokenStream fn describe(TokenStream input) {
    s := own parseStruct(input).unwrap();
    return quote { impl ::describe::Describe for #(s.name) { i32 fn describe(this) { return twice(4); } } };
}
";

#[test]
fn generators_and_their_code() {
    let describe = "pub trait Describe { i32 fn describe(this); }";
    let main = |uses: &str, derive: &str, call: &str| format!("{uses}\nuse shapes::twice;\n{derive}\nstruct P {{ i32 x; }}\nvoid fn main() {{ p := own P {{ x = 1 }}; println(\"{{0}}\", {call}); }}");
    let files = |m: &str| unused(&[("main.fl", m), ("describe.fl", describe), ("gen.fl", GENERATOR), ("shapes.fl", SHAPES)]);
    // The added code writes `twice`; the trait is there for its method.
    assert_eq!(files(&main("use describe::Describe;\nuse gen::Describe;", "#[derive(Describe)]", "p.describe()")), Vec::<String>::new());
    assert_eq!(files(&main("use describe::Describe;\nuse gen::Describe;", "#[derive(Describe)]", "p.x")), ["describe::Describe"]);
    assert_eq!(files(&main("use gen;", "#[derive(gen::Describe)]", "p.x")), Vec::<String>::new());
    assert_eq!(files(&main("use describe::Describe;\nuse gen::Describe;", "", "p.x")), ["describe::Describe", "gen::Describe", "shapes::twice"]);
    assert_eq!(files(&main("use std::serde::{Serialize, Deserialize};", "#[derive(Serialize)]", "twice(p.x)")), ["Deserialize"]);
    // The file with the generator has warnings of its own.
    let dir = project(&[("main.fl", &main("use gen::Describe;", "#[derive(Describe)]", "p.x")), ("describe.fl", describe), ("gen.fl", GENERATOR), ("shapes.fl", SHAPES)]);
    assert_eq!(names(&json(&dir, "gen.fl")), ["std::math"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_use_that_brings_the_file_is_needed() {
    let main = "use extra;\nvoid fn main() { println(\"{0}\", 5.triple()); }";
    // Without this `use` there would be no `triple`.
    assert_eq!(unused(&[("main.fl", main), ("extra.fl", "pub trait Triple { i32 fn triple(this); }\nimpl Triple for i32 { i32 fn triple(this) { return this * 3; } }")]), Vec::<String>::new());
    let main = "use extra;\nvoid fn main() { }";
    assert_eq!(unused(&[("main.fl", main), ("extra.fl", "pub trait Triple { i32 fn triple(this); }\nimpl Triple for i32 { i32 fn triple(this) { return this * 3; } }")]), ["extra"]);
    assert_eq!(unused(&[("main.fl", main), ("extra.fl", "#[unsafe(export)] extern \"C\" i32 fn forC() { return 1; }")]), Vec::<String>::new());
    assert_eq!(unused(&[("main.fl", main), ("extra.fl", "pub i32 fn f() { return 1; }\n#[test]\nvoid fn works() { assertEq(f(), 1); }")]), Vec::<String>::new());
    assert_eq!(unused(&[("main.fl", main), ("extra.fl", "pub i32 fn f() { return 1; }")]), ["extra"]);
}

#[test]
fn use_only_for_tests() {
    let dir = project(&[("main.fl", "use shapes::{Dog, Loud, twice};\nuse std::math;\nvoid fn main() { }\n#[test]\nvoid fn works() { assertEq(Dog::new().shout(), 3); assertEq(math::max(twice(1), 1), 2); }"), ("shapes.fl", SHAPES)]);
    assert_eq!(names(&json(&dir, "main.fl")), Vec::<String>::new());
    // Where the tests are left out of the program it is not needed, as in Rust.
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(["run", "--interp"]).arg(dir.join("main.fl")).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && err.matches("unused `use`").count() == 2 && err.contains("`Dog`, `Loud`, `twice`") && err.contains("`std::math`"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cfg_test_before_the_use() {
    let run = |main: &str| {
        let dir = project(&[("main.fl", main), ("shapes.fl", SHAPES)]);
        let out = |cmd: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd).arg(dir.join("main.fl")).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stderr).unwrap()
        };
        let r = (out(&["run", "--interp"]), out(&["check"]));
        let _ = std::fs::remove_dir_all(&dir);
        r
    };
    let tests = "void fn main() { }\n#[cfg(test)] i32 fn four() { return twice(2); }\n#[test] void fn works() { assertEq(Dog::new().shout() + 1, four()); }";
    let (ran, checked) = run(&format!("#[cfg(test)] use shapes::{{Dog, Loud, twice}};\n{tests}"));
    assert!(ran.is_empty() && checked.is_empty(), "{ran}{checked}");
    // Without the attribute the warning says what to write: also for a trait that the tests
    // need for its methods, and for a name in a `#[cfg(test)]` function.
    let (ran, checked) = run(&format!("use shapes::{{Dog, Loud, twice}};\n{tests}"));
    for err in [ran, checked] {
        assert!(err.contains("`Dog`, `Loud`, `twice`") && err.contains("only the tests need it") && err.contains("write `#[cfg(test)]` before this `use`"), "{err}");
    }
    let (ran, _) = run(&format!("use shapes::{{Dog, Loud, twice, MAX}};\n{tests}"));
    assert_eq!(ran.matches("with `#[cfg(test)]` before it").count(), 3, "{ran}");
    assert!(ran.contains("remove `MAX` from the braces"), "{ran}");
}
