//! `flint def` / `flint refs`: Go to Definition, hover and Find All References for editors.

use std::io::Write;
use std::process::{Command, Stdio};

/// Runs `flint <cmd>` at the first `needle` (+ `skip` occurrences) in `src`
/// and returns the JSON answer.
fn ask(cmd: &str, src: &str, needle: &str, skip: usize) -> String {
    let mut line = 0;
    let mut col = 0;
    let mut seen = 0;
    'find: for (i, l) in src.lines().enumerate() {
        let mut from = 0;
        while let Some(c) = l[from..].find(needle) {
            if seen == skip {
                line = i;
                col = from + c + 1;
                break 'find;
            }
            seen += 1;
            from += c + 1;
        }
    }
    let dir = std::env::temp_dir().join(format!("flint_defs_{}_{}", std::process::id(), cmd));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("prog.fl");
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args([cmd, "--path", path.to_str().unwrap(), "--line", &line.to_string(), "--col", &col.to_string(), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(src.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The line (from 0) the definition is on, or `None`.
fn def_line(src: &str, needle: &str, skip: usize) -> Option<usize> {
    let out = ask("def", src, needle, skip);
    if out == "null" {
        return None;
    }
    let i = out.find("\"start\":{\"line\":").unwrap() + 16;
    Some(out[i..].split(',').next().unwrap().parse().unwrap())
}

const PROG: &str = "\
trait Shape {
    f64 fn area(this);
    f64 fn twice(this) { return this.area() * 2.0; }
}
struct Sq { f64 side; }
impl Shape for Sq {
    f64 fn area(this) { return this.side * this.side; }
}
enum Kind { Small, Big(i32) }
const i32 LIMIT = 10;
f64 fn total<T>(T s) where T : Shape {
    return s.area() + s.twice();
}
void fn main() {
    q := own Sq { side = 2.0 };
    println(\"{0}\", q.twice());
    println(\"{0}\", total(q));
    k := own Kind::Big(LIMIT);
    match (k) {
        Big(n) => { println(\"{0}\", n); }
        _ => { }
    }
    println(\"{0}\", q.side);
}
";

#[test]
fn local_variable() {
    assert_eq!(def_line(PROG, "q.twice", 0), Some(14));
}

#[test]
fn function_and_generic_param() {
    assert_eq!(def_line(PROG, "total(q)", 0), Some(10));
    assert_eq!(def_line(PROG, " s.area", 0), Some(10));
}

#[test]
fn methods_by_type() {
    // `q.twice()`: a default method of the trait `Shape`
    assert_eq!(def_line(PROG, "twice()", 0), Some(2));
    // `s.area()` on `T : Shape`: the trait's method
    assert_eq!(def_line(PROG, "area() +", 0), Some(1));
}

#[test]
fn fields_types_variants_globals() {
    assert_eq!(def_line(PROG, "side);", 0), Some(4));
    assert_eq!(def_line(PROG, "side = 2.0", 0), Some(4));
    assert_eq!(def_line(PROG, "Sq {", 1), Some(4));
    assert_eq!(def_line(PROG, "Big(LIMIT)", 0), Some(8));
    assert_eq!(def_line(PROG, "LIMIT)", 0), Some(9));
    assert_eq!(def_line(PROG, "Big(n)", 0), Some(8));
    assert_eq!(def_line(PROG, "n); }", 0), Some(19));
}

#[test]
fn names_in_contracts() {
    let src = "struct S { i32 n; }\ni32 fn f(\n    S s,\n    i32 k)\n    req k > 0, s.n > k ens result > k\n{ return s.n; }\nvoid fn main() { }\n";
    assert_eq!(def_line(src, "k > 0", 0), Some(3));
    assert_eq!(def_line(src, "s.n > k", 0), Some(2));
    assert_eq!(def_line(src, "n > k", 0), Some(0));
    assert_eq!(def_line(src, "result", 0), Some(1));
}

#[test]
fn nothing_on_keywords_and_literals() {
    assert_eq!(def_line(PROG, "2.0;", 0), None);
    assert_eq!(def_line(PROG, "return s", 0), None);
}

#[test]
fn hover_shows_type_and_declaration() {
    let out = ask("def", PROG, "q.twice", 0);
    assert!(out.contains("Sq q"), "{out}");
    let out = ask("def", PROG, "total(q)", 0);
    assert!(out.contains("f64 fn total<T>(T s) where T : Shape"), "{out}");
}

#[test]
fn works_with_type_errors() {
    let src = PROG.replace("println(\"{0}\", q.side);", "i32 bad = \"x\";\n    println(\"{0}\", q.side);");
    assert_eq!(def_line(&src, "side);", 0), Some(4));
}

#[test]
fn works_with_parse_errors_by_text() {
    let src = PROG.replace("println(\"{0}\", q.side);", "println(q.side");
    assert_eq!(def_line(&src, "total(q)", 0), Some(10));
    assert_eq!(def_line(&src, "q.twice", 0), Some(14));
}

#[test]
fn references_of_a_field() {
    let out = ask("refs", PROG, "side;", 0);
    // the declaration, `this.side` twice, `side = 2.0`, `q.side`
    assert_eq!(out.matches("\"file\"").count(), 5, "{out}");
}

#[test]
fn constants_of_types() {
    let src = "trait Shape {\n    const u32 SIDES;\n}\nstruct Sq { i32 a; }\nimpl Shape for Sq {\n    const u32 SIDES = 4;\n}\n\
        impl Sq {\n    const usize MAX = 3;\n}\nu32 fn f<T>() where T : Shape { return T::SIDES + 1; }\n\
        void fn main() { i32[Sq::MAX] a = [0; 3]; println(\"{0} {1}\", Sq::MAX * 2, Sq::SIDES); }\n";
    assert_eq!(def_line(src, "SIDES + 1", 0), Some(1));
    assert_eq!(def_line(src, "SIDES);", 0), Some(5));
    assert_eq!(def_line(src, "Sq::SIDES", 0), Some(3));
    assert_eq!(def_line(src, "MAX * 2", 0), Some(8));
    assert_eq!(def_line(src, "MAX] a", 0), Some(8));
    // the declaration, the length, `Sq::MAX * 2`
    let out = ask("refs", src, "MAX = 3", 0);
    assert_eq!(out.matches("\"file\"").count(), 3, "{out}");
    let out = ask("def", src, "MAX * 2", 0);
    assert!(out.contains("const usize MAX = 3"), "{out}");
}
