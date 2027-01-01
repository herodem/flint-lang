//! `flint complete`: the names an editor offers at the cursor, also in unfinished code.

use std::io::Write;
use std::process::{Command, Stdio};

/// The JSON answer for `src`, where `¦` is the cursor.
fn json(test: &str, src: &str) -> String {
    let at = src.find('¦').expect("no cursor");
    let line = src[..at].matches('\n').count();
    let col = src[src[..at].rfind('\n').map_or(0, |i| i + 1)..at].encode_utf16().count();
    let dir = std::env::temp_dir().join(format!("flint_complete_{}_{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("prog.fl");
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(["complete", "--path", path.to_str().unwrap(), "--line", &line.to_string(), "--col", &col.to_string(), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(src.replace('¦', "").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn names(test: &str, src: &str) -> Vec<String> {
    json(test, src).split("{\"name\":\"").skip(1).map(|p| p.split('"').next().unwrap().to_string()).collect()
}

#[track_caller]
fn offers(test: &str, src: &str, yes: &[&str], no: &[&str]) {
    let got = names(test, src);
    for n in yes {
        assert!(got.iter().any(|g| g == n), "`{n}` is not offered: {got:?}\n{src}");
    }
    for n in no {
        assert!(!got.iter().any(|g| g == n), "`{n}` is offered: {got:?}\n{src}");
    }
}

const PROG: &str = "\
use std::heap::List;
struct Pos { i32 x; i32 y; }
struct Player { i32 hp; Pos pos; }
trait Shape {
    type Unit;
    const u32 SIDES;
    f64 fn area(this);
    own Self fn unit();
}
impl Player {
    pub const i32 MAX = 100;
    pub own Player fn make() { return Player { hp = 1, pos = Pos { x = 0, y = 0 } }; }
    // Heals the player.
    pub void fn heal(mut this, i32 by) { this.hp += by; }
}
enum Kind { Small, Big(i32), Rect { f64 w, f64 h } }
";

/// `body` inside `main`, closed.
fn in_main(body: &str) -> String {
    format!("{PROG}void fn main() {{\n    mut p := own Player::make();\n    {body}\n}}\n")
}

#[test]
fn members() {
    offers("m1", &in_main("p.¦"), &["hp", "pos", "heal"], &["make", "MAX", "main"]);
    offers("m2", &in_main("p.pos.¦"), &["x", "y"], &["hp"]);
    offers("m3", &in_main("p.he¦al(1);"), &["hp", "heal"], &[]);
    offers("m4", &in_main("p.¦.x = 1;"), &["pos"], &["main"]);
    offers("m5", &in_main("mut l := List::of([1, 2]);\n    l.¦"), &["push", "len"], &["hp"]);
}

#[test]
fn details() {
    let out = json("details", &in_main("p.¦"));
    assert!(out.contains("Heals the player."), "{out}");
    assert!(out.contains("void fn heal(mut this, i32 by)"), "{out}");
    assert!(out.contains("\"insert\":\"heal($0)\""), "{out}");
}

#[test]
fn members_in_unfinished_code() {
    let want = &["hp", "pos", "heal"];
    offers("u1", &in_main("if (p.¦"), want, &[]);
    offers("u2", &in_main("println(1, p.¦"), want, &[]);
    offers("u3", &in_main("match (p.¦) {"), want, &[]);
    // The line before has no `;`, an earlier one is wrong, nothing is closed.
    offers("u4", &in_main("a := 1\n    p.¦"), want, &[]);
    offers("u5", &in_main("a := = 3;\n    b := 2\n    p.¦"), want, &[]);
    offers("u6", &format!("{PROG}void fn main() {{\n    p := own Player::make();\n    while (p.hp > 1) {{\n        p.¦"), want, &[]);
    // Mistakes in other declarations, before and after.
    offers("u7", &format!("void fn bad( {{ x = ; }}\n{}i32 fn worse() {{ return (1 + ; }}\n", in_main("p.¦")), want, &[]);
    // A mistake in types.
    offers("u8", &in_main("i32 n = \"text\";\n    missing(1);\n    p.¦"), want, &[]);
}

#[test]
fn members_of_type_parameters() {
    offers("t1", &format!("{PROG}void fn f<T>(&T s) where T : Shape {{ s.¦ }}"), &["area"], &["unit", "SIDES"]);
    offers("t2", &format!("{PROG}void fn f<T>(&T s) where T : Shape {{ return s.¦"), &["area"], &["unit"]);
    offers("t3", &format!("{PROG}void fn f<T>(&T s) where T : Shape {{ T::¦ }}\nvoid fn main() {{ }}"), &["unit", "SIDES", "Unit"], &["area", "Output"]);
}

#[test]
fn private_names() {
    let src = "use std::heap::List;\nvoid fn main() {\n    mut l := List::of([1]);\n    l.¦\n}\n";
    let std = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/std/heap.fl")).unwrap();
    assert!(std.contains("struct List<T>"));
    offers("private", src, &["push"], &["data", "cap"]);
}

#[test]
fn paths() {
    offers("p1", &in_main("a := Kind::¦"), &["Small", "Big", "Rect"], &["hp"]);
    offers("p2", &in_main("a := Player::¦;"), &["make", "MAX"], &["hp"]);
    offers("p3", &format!("use std::math;\n{}", in_main("a := math::¦")), &["sqrt", "PI"], &["hp"]);
    offers("p4", &in_main("a := i32::¦"), &["parse"], &[]);
    offers("p5", &in_main("a := ::std::¦"), &["heap", "math"], &["hp"]);
}

#[test]
fn uses() {
    offers("s1", "use ¦", &["std"], &[]);
    offers("s2", "use std::¦\nvoid fn main() { }\n", &["heap", "math"], &["main"]);
    offers("s3", "use std::heap::{List, ¦\nvoid fn main() { }\n", &["HashMap", "String"], &["main"]);
}

#[test]
fn fields_and_arms() {
    offers("f1", &in_main("q := Pos { ¦ };"), &["x", "y"], &["p"]);
    offers("f2", &in_main("q := Pos { x = 1, ¦"), &["y"], &["x"]);
    offers("f3", &in_main("k := Kind::Small;\n    match (k) {\n        Small => { }\n        ¦\n    }"), &["Big", "Rect"], &["Small", "p"]);
}

#[test]
fn in_the_value_of_a_block() {
    offers("b1", &in_main("n := match (1 < 2 ? Kind::Small : Kind::Small) { Small => { other := 1; p.¦ } _ => 1 };"), &["hp", "heal"], &["main"]);
    offers("b2", &in_main("n := match (Kind::Small) { Small => { other := 1; ot¦ } _ => 1 };"), &["other"], &[]);
    offers("b3", &in_main("n := match (Kind::Small) { Small => { other := 1; p.copy() } _ => own Player::make() };\n    n.¦"), &["hp"], &[]);
}

#[test]
fn names_in_scope() {
    offers("n1", &in_main("if (true) { inner := 1; }\n    ¦\n    later := 2;"), &["p", "Player", "main", "List", "return"], &["inner", "later", "hp"]);
    offers("n2", &format!("{PROG}i32 fn f(i32 first) {{ return fi¦ }}"), &["first"], &[]);
}

#[test]
fn nothing_here() {
    for (i, body) in ["println(\"p.¦\");", "// p.¦", "/* p.¦ */", "a := 1.¦", "i32 cou¦"].iter().enumerate() {
        assert_eq!(names(&format!("e{i}"), &in_main(body)), Vec::<String>::new(), "{body}");
    }
}

#[test]
fn after_computed_lengths() {
    // Lengths computed when compiling before the cursor, in a type and in a value (tests/const_lens.rs).
    let prog = |body: &str| format!("const i32 fn seats(i32 rows) {{ return rows * 6; }}\n{}", in_main(body));
    offers("n1", &prog("i32[seats(2)] a = [0; seats(2)];\n    p.¦"), &["hp", "heal"], &["main"]);
    offers("n2", &prog("Pos[2 * 1] a = [Pos { x = 1, y = 2 }, Pos { x = 3, y = 4 }];\n    a[0].¦"), &["x", "y"], &["hp"]);
    offers("n3", &prog("i32[se¦] a = [0; 12];"), &["seats"], &[]);
    // Computed numbers among type arguments (tests/const_args.rs).
    let own = |body: &str| format!("struct Buf<T, usize N> {{ T[N] d; }}\n{}", prog(body));
    offers("n4", &own("Buf<Pos, { seats(1) - 5 }> a = own Buf { d = [Pos { x = 1, y = 2 }] };\n    a.d[0].¦"), &["x", "y"], &["hp"]);
    offers("n5", &own("Buf<u8, { 2 > 1 ? 1 : 2 }> a = own Buf { d = [1] };\n    a.¦"), &["d"], &["hp"]);
    offers("n6", &own("Buf<u8, { 1 + se¦ }> a = own Buf { d = [1] };"), &["seats"], &[]);
    offers("n7", &own("Buf<u8, { se¦ }> a = own Buf { d = [1] };"), &["seats"], &[]);
}

/// The path of the `use` that `name` comes with, and the file with the change made.
fn with_use(test: &str, src: &str, name: &str) -> (String, String) {
    let out = json(test, src);
    let item = out.split("{\"name\":\"").find(|p| p.starts_with(&format!("{name}\""))).unwrap_or_else(|| panic!("`{name}` is not offered: {out}"));
    let u = item.split("\"use\":").nth(1).unwrap_or_else(|| panic!("`{name}` has no `use`: {item}"));
    let text = |key: &str| u.split(&format!("\"{key}\":\"")).nth(1).unwrap().split('"').next().unwrap().replace("\\n", "\n");
    let nums: Vec<usize> = u.split("\"range\":").nth(1).unwrap().split("\"text\"").next().unwrap().split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
    let src = src.replace('¦', "");
    // (the lines with a `use` are ASCII here)
    let at = |line: usize, col: usize| src.split_inclusive('\n').take(line).map(str::len).sum::<usize>() + col;
    let (from, to) = (at(nums[0], nums[1]), at(nums[2], nums[3]));
    (text("path"), format!("{}{}{}", &src[..from], text("text"), &src[to..]))
}

#[test]
fn names_without_use() {
    let body = "void fn main() {\n    m := HashM¦\n}\n";
    let done = |s: &str| s.replace('¦', "");
    let (path, new) = with_use("w1", body, "HashMap");
    assert_eq!(path, "std::heap::HashMap");
    assert_eq!(new, format!("use std::heap::HashMap;\n\n{}", done(body)));
    // Next to what is there.
    for (i, (old, new)) in [
        ("use std::heap::List;\n", "use std::heap::{List, HashMap};\n"),
        ("use std::heap::{Box, List};\n", "use std::heap::{Box, HashMap, List};\n"),
        ("use std::heap::{List, Box as B};\n", "use std::heap::{List, Box as B, HashMap};\n"),
        ("use std::math; // sums\nuse std::heap::List as L;\n", "use std::math; // sums\nuse std::heap::List as L;\nuse std::heap::HashMap;\n"),
        ("// The program.\n\n// The start.\n", "// The program.\n\nuse std::heap::HashMap;\n\n// The start.\n"),
        ("#![noMain]\n\n", "#![noMain]\n\nuse std::heap::HashMap;\n\n"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(with_use(&format!("w2{i}"), &format!("{old}{body}"), "HashMap").1, format!("{new}{}", done(body)));
    }
    // A whole module, and what is behind `::`.
    assert_eq!(with_use("w3", "void fn main() { mat¦ }", "math").0, "std::math");
    assert_eq!(with_use("w4", "void fn main() { math::¦ }", "sqrt").0, "std::math");
    assert_eq!(with_use("w5", "void fn main() { m := HashMap::¦ }", "new").0, "std::heap::HashMap");
    // The short path of a name that a module passes on.
    assert_eq!(with_use("w6", "void fn f(Ser¦", "Serialize").0, "std::serde::Serialize");
}

#[test]
fn no_use_for_known_names() {
    for (i, src) in ["use std::heap::List;\nvoid fn main() { Li¦ }", "struct List { i32 x; }\nvoid fn main() { Li¦ }", "use std::heap::List;\nvoid fn main() { a := List::¦ }", "void fn main() { a := String::¦ }"].iter().enumerate() {
        let out = json(&format!("k{i}"), src);
        let name = if i < 2 { "List" } else if i == 2 { "of" } else { "from" };
        let item = out.split("{\"name\":\"").find(|p| p.starts_with(&format!("{name}\""))).unwrap_or_else(|| panic!("{name}: {out}"));
        assert!(!item.contains("\"use\":"), "{item}");
    }
    // Without the heap only what works there.
    offers("k9", "#![noStd]\nvoid fn f() { ¦ }", &["math"], &["HashMap", "File", "deriveHash"]);
}

#[test]
fn names_of_the_project() {
    let dir = std::env::temp_dir().join(format!("flint_complete_{}_project", std::process::id()));
    std::fs::create_dir_all(dir.join("geometry")).unwrap();
    std::fs::write(dir.join("geometry/vector.fl"), "pub struct Vec2 { pub f64 x; }\nstruct Hidden { i32 y; }\n").unwrap();
    std::fs::write(dir.join("other.fl"), "pub i32 fn ofOther() { return 1; }\nvoid fn main() { }\n").unwrap();
    let src = "use std::math;\nvoid fn main() { ¦ }";
    let (path, new) = with_use("project", src, "Vec2");
    assert_eq!(path, "geometry::vector::Vec2");
    assert!(new.starts_with("use std::math;\nuse geometry::vector::Vec2;\nvoid"), "{new}");
    // (a file with `main` is another program)
    offers("project", src, &["vector"], &["Hidden", "ofOther"]);
}

/// Every `use` that is offered is one the compiler takes.
#[test]
fn offered_uses_work() {
    let out = json("all", "void fn main() { ¦ }");
    let paths: Vec<&str> = out.split("\"use\":{\"path\":\"").skip(1).map(|p| p.split('"').next().unwrap()).collect();
    assert!(paths.len() > 100, "{paths:?}");
    let uses: String = paths.iter().enumerate().map(|(i, p)| format!("use {p} as name{i};\n")).collect();
    let file = std::env::temp_dir().join(format!("flint_complete_{}_uses.fl", std::process::id()));
    std::fs::write(&file, format!("{uses}void fn main() {{ }}\n")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("check").arg(&file).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}
