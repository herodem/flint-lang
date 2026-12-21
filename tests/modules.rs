//! Tests of modules: programs made of several files, `use`, `pub` and the
//! standard library `std`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files (`path`, text) into a new temporary folder and returns it.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_modules_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (name, text) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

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

/// Runs `flint <cmd> main.fl` in the project folder: (success, stdout, stderr).
fn flint_in(dir: &Path, cmd: &str, file: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] })
        .arg(dir.join(file))
        .output()
        .unwrap();
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn run(files: &[(&str, &str)]) -> (bool, String, String) {
    let dir = project(files);
    let r = flint_in(&dir, "run", "main.fl");
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn run_ok(files: &[(&str, &str)]) -> String {
    let (ok, out, err) = run(files);
    assert!(ok, "expected success, got:\n{err}");
    out
}

fn run_err(files: &[(&str, &str)]) -> String {
    let (ok, _, err) = run(files);
    assert!(!ok, "expected an error");
    err
}

const SHAPES: &str = r#"
pub enum Kind { Round, Square }

pub struct Circle { f64 r; }

impl Circle {
    pub own Circle fn new(f64 r) { return Circle { r = r }; }
    pub f64 fn area(this) { return 3.0 * this.r * this.r; }
    f64 fn secret(this) { return this.r; }
}

pub struct Rect { pub f64 w; pub f64 h; }

impl Rect {
    pub f64 fn area(this) { return this.w * this.h; }
}

pub own Rect fn square(f64 side) { return Rect { w = side, h = side }; }

pub string fn describe(Kind k) {
    match (k) {
        Kind::Round => { return "round"; }
        Kind::Square => { return "square"; }
    }
}

i32 fn helper() { return 1; }
pub i32 fn usesHelper() { return helper() + 1; }
"#;

#[test]
fn whole_module() {
    let out = run_ok(&[
        ("shapes.fl", SHAPES),
        (
            "main.fl",
            r#"
use shapes;
void fn main() {
    c := own shapes::Circle::new(2.0);
    println("{0}", c.area());
    r := own shapes::Rect { w = 2.0, h = 3.0 };
    println("{0}", r.area());
    println("{0}", r.w);
    println("{0}", shapes::describe(shapes::Kind::Round));
    shapes::Rect q = own shapes::square(3.0);
    println("{0}", q.h);
    println("{0}", shapes::usesHelper());
}
"#,
        ),
    ]);
    assert_eq!(out, "12\n6\n2\nround\n3\n2\n");
}

#[test]
fn single_items_braces_and_as() {
    let out = run_ok(&[
        ("shapes.fl", SHAPES),
        (
            "main.fl",
            r#"
use shapes::Circle;
use shapes::{Rect, square as sq};
use shapes as s;
void fn main() {
    c := own Circle::new(1.0);
    Rect r = own sq(2.0);
    println("{0}", c.area() + r.area());
    println("{0}", s::describe(s::Kind::Square));
}
"#,
        ),
    ]);
    assert_eq!(out, "7\nsquare\n");
}

#[test]
fn modules_in_folders() {
    let out = run_ok(&[
        ("geo/vec.fl", "pub copy struct V2 { pub i32 x; pub i32 y; }\npub V2 fn add(V2 a, V2 b) { return V2 { x = a.x + b.x, y = a.y + b.y }; }\n"),
        ("geo/shapes/dot.fl", "use geo::vec::V2;\npub i32 fn sum(V2 v) { return v.x + v.y; }\n"),
        (
            "main.fl",
            "use geo::vec;\nuse geo::shapes::dot;\nvoid fn main() { v := vec::add(vec::V2 { x = 1, y = 2 }, vec::V2 { x = 3, y = 4 }); println(\"{0}\", dot::sum(v)); }\n",
        ),
    ]);
    assert_eq!(out, "10\n");
}

#[test]
fn modules_may_use_each_other() {
    let out = run_ok(&[
        ("a.fl", "use b;\npub i32 fn ping(i32 n) { if (n == 0) { return 0; } return 1 + b::pong(n - 1); }\n"),
        ("b.fl", "use a;\npub i32 fn pong(i32 n) { if (n == 0) { return 0; } return 10 + a::ping(n - 1); }\n"),
        ("main.fl", "use a;\nvoid fn main() { println(\"{0}\", a::ping(3)); }\n"),
    ]);
    assert_eq!(out, "12\n");
}

#[test]
fn generics_traits_globals_across_modules() {
    let out = run_ok(&[
        (
            "util.fl",
            r#"
pub struct Stack<T, usize N> where T : Copy { T[N] items; pub usize count; }
impl<T, usize N> Stack<T, N> where T : Copy {
    pub own Stack<T, N> fn filled(T zero) { return Stack<T, N> { items = [zero; N], count = 0 }; }
    pub void fn push(mut this, T value) { this.items[this.count] = value; this.count++; }
    pub T fn top(this) { return this.items[this.count - 1]; }
}
pub trait Named {
    string fn name(this);
    own String fn greet(this) { return "hi " + this.name(); }
}
pub type Score = i32;
pub static i32 START = compute();
const i32 fn compute() { return 40 + 2; }
pub enum Opt<T> { Has(T), Nothing }
"#,
        ),
        (
            "main.fl",
            r#"
use util::{Stack, Named, Score as Points, START};
use util as u;
struct Dog { string n; }
impl Named for Dog { string fn name(this) { return this.n; } }
void fn main() {
    mut s := own Stack<i32, 4>::filled(0);
    s.push(5);
    println("{0}", s.top());
    mut s2 := own u::Stack<u8, 2>::filled(1);
    s2.push(3);
    println("{0}", s2.top());
    println("{0}", Dog { n = "Rex" }.greet());
    Points p = 7;
    println("{0}", p + START);
    o := own u::Opt<i32>::Has(4);
    match (o) {
        u::Opt::Has(v) => { println("{0}", v); }
        Nothing => { println("none"); }
    }
}
"#,
        ),
    ]);
    assert_eq!(out, "5\n3\nhi Rex\n49\n4\n");
}

#[test]
fn std_math() {
    let out = run_ok(&[(
        "main.fl",
        r#"
use std::math;
use std::math::{min, max};
void fn main() {
    println("{0}", max(3, 7));
    println("{0}", min("pear", "apple"));
    println("{0}", math::clamp(15, 0, 10));
    println("{0}", math::clamp(-3, 0, 10));
    println("{0}", math::abs(-5));
    println("{0}", math::pow(2, 10));
    println("{0}", math::gcd(12, -18));
    println("{0}", string::format("{0:F4}", math::sqrt(2.0)));
    println("{0}", math::sign(-9));
    println("{0}", math::PI > 3.14);
}
"#,
    )]);
    assert_eq!(out, "7\napple\n10\n0\n5\n1024\n6\n1.4142\n-1\ntrue\n");
}

#[test]
fn local_names_hide_imported_ones() {
    let out = run_ok(&[(
        "main.fl",
        "use std::math::max;\nvoid fn main() { i32 fn(i32, i32) max = (i32 fn(i32 a, i32 b) => a + b); println(\"{0}\", max(1, 2)); }\nvoid fn other() { println(\"{0}\", max(1, 2)); }\n",
    )]);
    assert_eq!(out, "3\n");
}

#[test]
fn private_function() {
    let err = run_err(&[("shapes.fl", SHAPES), ("main.fl", "use shapes;\nvoid fn main() { println(\"{0}\", shapes::helper()); }\n")]);
    assert!(err.contains("function `helper` is private in module `shapes`"), "{err}");
    assert!(err.contains("write `pub` before its declaration in `shapes.fl`"), "{err}");
}

#[test]
fn private_item_in_use() {
    let err = run_err(&[("shapes.fl", SHAPES), ("main.fl", "use shapes::helper;\nvoid fn main() { }\n")]);
    assert!(err.contains("function `helper` is private in module `shapes`"), "{err}");
}

#[test]
fn private_field() {
    let err = run_err(&[
        ("shapes.fl", SHAPES),
        ("main.fl", "use shapes;\nvoid fn main() { c := own shapes::Circle::new(1.0); println(\"{0}\", c.r); }\n"),
    ]);
    assert!(err.contains("field `r` of `shapes::Circle` is private"), "{err}");
}

#[test]
fn private_field_blocks_struct_literal() {
    let err = run_err(&[("shapes.fl", SHAPES), ("main.fl", "use shapes;\nvoid fn main() { c := shapes::Circle { r = 1.0 }; }\n")]);
    assert!(err.contains("`shapes::Circle` cannot be created here: field `r` is private"), "{err}");
}

#[test]
fn private_method() {
    let err = run_err(&[
        ("shapes.fl", SHAPES),
        ("main.fl", "use shapes;\nvoid fn main() { c := own shapes::Circle::new(1.0); println(\"{0}\", c.secret()); }\n"),
    ]);
    assert!(err.contains("method `secret` of `shapes::Circle` is private"), "{err}");
}

#[test]
fn missing_module() {
    let err = run_err(&[("main.fl", "use physics;\nvoid fn main() { }\n")]);
    assert!(err.contains("module `physics` not found"), "{err}");
    assert!(err.contains("physics.fl"), "{err}");
}

#[test]
fn folder_is_not_a_module() {
    let err = run_err(&[("game/a.fl", "pub i32 fn f() { return 1; }\n"), ("main.fl", "use game;\nvoid fn main() { }\n")]);
    assert!(err.contains("module `game` not found"), "{err}");
    assert!(err.contains("use game::a;"), "{err}");
}

#[test]
fn missing_item() {
    let err = run_err(&[("main.fl", "use std::math::foo;\nvoid fn main() { }\n")]);
    assert!(err.contains("module `std::math` has no `foo`"), "{err}");
    assert!(err.contains("it has:"), "{err}");
}

#[test]
fn name_clashes() {
    let err = run_err(&[("main.fl", "use std::math::max;\nuse std::math::{max};\nvoid fn main() { }\n")]);
    assert!(err.contains("`max` is already used by another `use`"), "{err}");
    let err = run_err(&[("main.fl", "use std::math::max;\ni32 fn max(i32 a) { return a; }\nvoid fn main() { }\n")]);
    assert!(err.contains("`max` is both brought in by `use` and declared in this file"), "{err}");
    let err = run_err(&[("main.fl", "use std::math;\nvoid fn main() { math := 3; }\n")]);
    assert!(err.contains("`math` is the name of a module in this file"), "{err}");
}

#[test]
fn use_errors() {
    let err = run_err(&[("main.fl", "use std::math\nvoid fn main() { }\n")]);
    assert!(err.contains("missing `;` after `use`"), "{err}");
    let err = run_err(&[("main.fl", "void fn main() { use std::math; }\n")]);
    assert!(err.contains("`use` must be written at the top level"), "{err}");
    let err = run_err(&[("main.fl", "use std;\nvoid fn main() { }\n")]);
    assert!(err.contains("names the whole standard library"), "{err}");
    let err = run_err(&[("main.fl", "use main;\nvoid fn main() { }\n")]);
    assert!(err.contains("the main file cannot be used as a module"), "{err}");
}

#[test]
fn methods_only_in_own_module() {
    let err = run_err(&[
        ("shapes.fl", SHAPES),
        ("main.fl", "use shapes;\nimpl shapes::Rect { f64 fn twice(this) { return this.w * 2.0; } }\nvoid fn main() { }\n"),
    ]);
    assert!(err.contains("methods of `shapes::Rect` can only be added in the file where it is declared"), "{err}");
}

#[test]
fn pub_rules() {
    let err = run_err(&[("main.fl", "pub impl Printable for i32 { }\nvoid fn main() { }\n")]);
    assert!(err.contains("`pub` is not written on `impl`"), "{err}");
    let err = run_err(&[
        ("main.fl", "struct P { i32 x; }\nimpl Printable for P { pub void fn write(this, mut Writer out) { out.write(\"p\"); } }\nvoid fn main() { }\n"),
    ]);
    assert!(err.contains("methods of a trait are public with the trait"), "{err}");
}

#[test]
fn errors_point_into_the_right_file() {
    let err = run_err(&[("lib.fl", "pub i32 fn f() { return true; }\n"), ("main.fl", "use lib;\nvoid fn main() { println(\"{0}\", lib::f()); }\n")]);
    assert!(err.contains("lib.fl:1:"), "{err}");
    let (ok, _, err) = run(&[("lib.fl", "pub i32 fn at(usize i) { i32[2] a = [1, 2]; return a[i]; }\n"), ("main.fl", "use lib;\nvoid fn main() { println(\"{0}\", lib::at(5)); }\n")]);
    assert!(!ok);
    assert!(err.contains("Runtime error") && err.contains("lib.fl:1:"), "{err}");
}

#[test]
fn check_a_module_on_its_own() {
    // A file with `pub` items and no `main` is a module: `check` needs no `main`.
    let dir = project(&[("lib.fl", "pub i32 fn f() { return 1; }\n")]);
    let (ok, out, err) = flint_in(&dir, "check", "lib.fl");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}");
    assert!(out.contains("OK"), "{out}");
}

/// `flint check --json --path file -` as the editor runs it.
fn check_json(dir: &Path, file: &str, text: &str) -> String {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(["check", "--json", "--path"])
        .arg(dir.join(file))
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn editor_checks_a_module_of_a_project() {
    let dir = project(&[
        ("main.fl", "use game::a;\nvoid fn main() { println(\"{0}\", a::f()); }\n"),
        ("game/a.fl", "use game::b;\npub i32 fn f() { return b::g(); }\n"),
        ("game/b.fl", "pub i32 fn g() { return 1; }\n"),
    ]);
    // The text from the editor replaces the file on disk.
    let json = check_json(&dir, "game/a.fl", "use game::b;\npub i32 fn f() { return b::g() + x; }\n");
    assert!(json.contains("cannot find variable `x`"), "{json}");
    assert!(json.contains("\"line\":1"), "{json}");
    // An error in a used file is shown at the `use`.
    std::fs::write(dir.join("game/b.fl"), "pub i32 fn g() { return true; }\n").unwrap();
    let json = check_json(&dir, "main.fl", "use game::a;\nvoid fn main() { println(\"{0}\", a::f()); }\n");
    assert!(json.contains("in `game/b.fl` (line 1)"), "{json}");
    assert!(json.contains("\"start\":{\"line\":0,\"col\":0}"), "{json}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn modules_example_runs() {
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg("run").arg("--interp")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/modules/main.fl"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", strip(&out.stderr));
}

#[test]
fn pub_use_and_globs() {
    let out = run_ok(&[
        ("geo/shapes.fl", "pub copy struct Point { pub f64 x; pub f64 y; }\npub f64 fn len(Point p) { return p.x + p.y; }\nf64 fn hidden() { return 1.0; }\n"),
        ("geo/units.fl", "pub const f64 SCALE = 2.0;\n"),
        ("geo.fl", "pub use geo::shapes::{Point, len as size};\npub use geo::units::*;\n"),
        (
            "main.fl",
            r#"
use geo;
use geo::*;
use std::math::*;
void fn main() {
    p := Point { x = 1.0, y = 2.0 };
    println("{0}", size(p) * SCALE);
    println("{0}", max(3, 4));
    q := geo::Point { x = 5.0, y = 0.0 };
    println("{0}", geo::size(q));
}
"#,
        ),
    ]);
    assert_eq!(out, "6\n4\n5\n");
    // Own declarations win over `*`; a private item stays private.
    let out = run_ok(&[(
        "main.fl",
        r#"
use std::math::*;
i32 fn max(i32 a, i32 b) { return 100; }
void fn main() { println("{0}", max(1, 2)); }
"#,
    )]);
    assert_eq!(out, "100\n");
    let err = run_err(&[
        ("lib.fl", "pub use helper::secret;\n"),
        ("helper.fl", "i32 fn secret() { return 1; }\npub i32 fn open() { return 2; }\n"),
        ("main.fl", "use lib::secret;\nvoid fn main() { println(\"{0}\", secret()); }\n"),
    ]);
    assert!(err.contains("private"), "{err}");
}

#[test]
fn prelude_names_can_be_replaced() {
    // `drop` and `String` come from `std::prelude`; a file's own ones win.
    let out = run_ok(&[(
        "main.fl",
        r#"
struct String { i32 n; }
void fn drop(i32 x) { println("{0}", x); }
void fn main() {
    s := own String { n = 3 };
    drop(s.n);
    t := "a" + "b";
    println("{0}", t);
}
"#,
    )]);
    assert_eq!(out, "3\nab\n");
}

/// `[modules] board = "boards/esp32.fl"` in flint.toml: `use board;` means that
/// file, so another board is one line in flint.toml.
#[test]
fn module_names_from_flint_toml() {
    let files = [
        ("boards/esp32.fl", "pub i32 fn id() { return 32; }\n"),
        ("boards/c3.fl", "pub i32 fn id() { return 3; }\n"),
        ("main.fl", "use board;\nuse board::id;\nvoid fn main() { println(\"{0}\", board::id() + id()); }\n"),
        ("flint.toml", "[modules]\nboard = \"boards/esp32.fl\"\n"),
    ];
    let dir = project(&files);
    let (ok, out, err) = flint_in(&dir, "run", "main.fl");
    assert!(ok, "{err}");
    assert_eq!(out, "64\n");
    std::fs::write(dir.join("flint.toml"), "[modules]\nboard = \"boards/c3.fl\"\n").unwrap();
    let (ok, out, err) = flint_in(&dir, "run", "main.fl");
    assert!(ok, "{err}");
    assert_eq!(out, "6\n");
    std::fs::write(dir.join("flint.toml"), "[modules]\nboard = \"boards/none.fl\"\n").unwrap();
    let (ok, _, err) = flint_in(&dir, "run", "main.fl");
    assert!(!ok);
    assert!(err.contains("`board` stands for"), "{err}");
    std::fs::write(dir.join("flint.toml"), "[modules]\nstd = \"boards/c3.fl\"\n").unwrap();
    let (ok, _, err) = flint_in(&dir, "run", "main.fl");
    assert!(!ok);
    assert!(err.contains("`std` cannot be a module name"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
