//! Tests of fixed-length arrays, slices, ranges and `foreach`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_array_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] })
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let strip = |b: &[u8]| {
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
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn run_ok(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}



#[test]
fn arrays_example_runs() {
    let out = run_ok(&example("arrays.fl"));
    assert_eq!(
        out,
        "3\n1\n3\n[10, 0, 1, 0, 50]\n1\n10\n[2]\n[20, 0, 1, 0, 50]\n[20, 0, 1, 7, 50]\n[[0, 0, 0], [0, 0, 9]]\n3\n9\n1\n2\n3\nJan 13\nEva 15\n"
    );
}

#[test]
fn literal_repeat_index_and_length() {
    let out = run_ok("void fn main() { i32[3] a = [4, 5, 6]; b := [7; 2]; println(\"{0}\", a[1]); println(\"{0}\", a[$]); println(\"{0}\", a[$ - 1]); println(\"{0}\", b); println(\"{0}\", a.len); }");
    assert_eq!(out, "5\n6\n5\n[7, 7]\n3\n");
}

#[test]
fn value_is_required() {
    // An array can get its value later, but every element needs one before it is used.
    check_err("void fn main() { i32[3] a; println(\"{0}\", a); }", &["`a` is used before it gets a value"]);
    check_err("void fn main() { mut i32[3] a; a[0] = 1; }", &["`a` is used before it gets a value"]);
}

#[test]
fn count_must_match_type() {
    check_err("void fn main() { i32[3] a = [1, 2]; }", &["`i32[3]` needs 3 values, but 2 are given"]);
    check_err("void fn main() { i32[3] a = [0; 4]; }", &["mismatched types", "length is part of an array's type"]);
}

#[test]
fn repeat_needs_constant_and_copy_value() {
    check_err("void fn main() { n := 3; a := [0; n]; }", &["must be known when the program is compiled"]);
    check_err("struct P { i32 x; } void fn main() { a := [P { x = 1 }; 3]; }", &["copies the value", "list the values with commas"]);
}

#[test]
fn constant_index_out_of_bounds_is_compile_error() {
    check_err("void fn main() { a := [1, 2, 3]; println(\"{0}\", a[3]); }", &["index 3 is out of bounds for `i32[3]`"]);
    check_err("void fn main() { a := [1, 2, 3]; println(\"{0}\", a[0..5]); }", &["the slice ends at 5"]);
}

#[test]
fn index_out_of_bounds_at_run_time() {
    let (ok, _, err) = flint("run", "void fn main() { a := [1, 2, 3]; mut i := 2; i++; println(\"{0}\", a[i]); }");
    assert!(!ok);
    assert!(err.contains("index 3 is out of bounds: the array has 3 elements"), "{err}");
}

#[test]
fn ranges_inclusive_and_exclusive() {
    let out = run_ok("i32 fn sum(i32[] s) { mut t := 0; foreach (x in s) { t += x; } return t; } void fn main() { a := [1, 2, 3, 4, 5]; println(\"{0}\", sum(a[1..3])); println(\"{0}\", sum(a[1..<3])); println(\"{0}\", sum(a[0..$])); println(\"{0}\", sum(a[2..$ - 1])); }");
    assert_eq!(out, "9\n5\n15\n7\n");
}

#[test]
fn dollar_only_inside_brackets() {
    check_err("void fn main() { println(\"{0}\", $); }", &["`$` (the last index) can only be used inside `[ ]`"]);
}

#[test]
fn elements_need_mut_array() {
    check_err("void fn main() { a := [1, 2, 3]; a[0] = 5; }", &["because `a` is not `mut`"]);
    let out = run_ok("void fn main() { mut a := [1, 2, 3]; a[0] = 5; a[1] += 10; a[2]++; println(\"{0}\", a); }");
    assert_eq!(out, "[5, 12, 4]\n");
}

#[test]
fn arrays_of_copy_elements_are_copied() {
    let out = run_ok("void fn main() { mut a := [1, 2]; mut b := a; b[0] = 9; println(\"{0}\", a); println(\"{0}\", b); }");
    assert_eq!(out, "[1, 2]\n[9, 2]\n");
}

#[test]
fn slice_parameters_take_any_length() {
    let out = run_ok("usize fn n(i32[] s) { return s.len; } void fn main() { println(\"{0}\", n([1, 2])); println(\"{0}\", n([0; 7])); }");
    assert_eq!(out, "2\n7\n");
}

#[test]
fn mut_slice_writes_through() {
    let out = run_ok("void fn zero(mut i32[] s) { foreach (mut x in s) { x = 0; } } void fn main() { mut a := [1, 2, 3, 4]; zero(mut a[1..2]); println(\"{0}\", a); m := mut a[0..<1]; m[0] = 8; println(\"{0}\", a); }");
    assert_eq!(out, "[1, 0, 0, 4]\n[8, 0, 0, 4]\n");
}

#[test]
fn read_slice_param_cannot_change() {
    check_err("void fn f(i32[] s) { s[0] = 1; } void fn main() { }", &["`s` is a read-only parameter", "mut i32[] s"]);
}

#[test]
fn slice_marker_must_match_parameter() {
    check_err("void fn f(mut i32[] s) { } void fn main() { mut b := [1, 2]; f(b); }", &["must be marked `mut`", "write `mut b`"]);
    check_err("void fn f(i32[] s) { } void fn main() { mut b := [1, 2]; f(mut b[0..1]); }", &["`mut` is not needed", "b[0..1]"]);
}

#[test]
fn slice_borrows_the_array() {
    check_err(
        "void fn main() { mut a := [1, 2, 3]; s := a[0..1]; a[0] = 5; println(\"{0}\", s[0]); }",
        &["cannot change `a` because it is borrowed"],
    );
    check_err(
        "void fn main() { mut b := [1, 2, 3]; m := mut b[0..1]; k := mut b[2..2]; m[0] = 1; k[0] = 2; }",
        &["already lent for changing"],
    );
}

#[test]
fn slices_cannot_be_stored() {
    check_err("struct P { i32[] s; } void fn main() { }", &["field `s` cannot be a slice"]);
    check_err("void fn f(own i32[] x) { } void fn main() { }", &["cannot be an `own` parameter"]);
    check_err("void fn f(i32[3][] x) { } void fn main() { }", &["only the first `[ ]` can be empty"]);
    check_err("i32[] fn f(i32[] x) { a := [1, 2]; return a[0..1]; } void fn main() { }", &["cannot return a borrow of local variable `a`"]);
}

#[test]
fn two_dimensional_arrays() {
    let out = run_ok("i32 fn total(i32[][3] m) { mut t := 0; foreach (row in m) { foreach (x in row) { t += x; } } return t; } void fn main() { mut i32[2][3] g = [[0; 3]; 2]; g[1][2] = 5; g[0][0] = 1; println(\"{0}\", g); println(\"{0}\", g.len); println(\"{0}\", g[0].len); println(\"{0}\", total(g)); i32[2][3] h = [1; 2, 3]; println(\"{0}\", total(h)); }");
    assert_eq!(out, "[[1, 0, 0], [0, 0, 5]]\n2\n3\n6\n6\n");
    check_err("void fn main() { i32[2][3] m = [0; 3, 2]; }", &["written in index order"]);
}

#[test]
fn foreach_read_and_mut() {
    let out = run_ok("void fn main() { mut a := [1, 2, 3]; foreach (mut x in a) { x *= 10; } foreach (x in a) { println(\"{0}\", x); } }");
    assert_eq!(out, "10\n20\n30\n");
    check_err("void fn main() { a := [1, 2]; foreach (x in a) { x = 5; } }", &["foreach (mut x in ...)"]);
    check_err("void fn main() { b := [1, 2]; foreach (mut x in b) { x = 1; } }", &["`b` is not `mut`"]);
}

#[test]
fn foreach_over_structs_borrows() {
    let out = run_ok("struct P { string n; i32 hp; } void fn main() { mut ps := own [P { n = \"a\", hp = 1 }, P { n = \"b\", hp = 2 }]; foreach (mut p in ps) { p.hp += 1; } foreach (p in ps) { println(\"{0}\", p.n); println(\"{0}\", p.hp); } }");
    assert_eq!(out, "a\n2\nb\n3\n");
    check_err(
        "void fn main() { mut names := own [own String::from(\"a\"), own String::from(\"b\")]; foreach (n in names) { names[0] = own String::from(\"x\"); println(\"{0}\", n); } }",
        &["cannot change `names` because it is borrowed"],
    );
}

#[test]
fn foreach_ranges_break_continue_return() {
    let out = run_ok("i32 fn find(i32[] s, i32 v) { foreach (i in 0..<s.len) { if (s[i] == v) { return (i32)i; } } return -1; } void fn main() { foreach (i in 1..5) { if (i == 2) { continue; } if (i == 4) { break; } println(\"{0}\", i); } println(\"{0}\", find([5, 6, 7], 7)); println(\"{0}\", find([5], 1)); }");
    assert_eq!(out, "1\n3\n2\n-1\n");
    check_err("void fn main() { foreach (mut i in 0..2) { } }", &["numbers of a range cannot be changed"]);
    check_err("void fn main() { x := 5; foreach (i in x) { } }", &["goes through arrays, slices and iterators"]);
}

#[test]
fn elements_of_move_types() {
    check_err("void fn main() { names := own [own String::from(\"a\"), own String::from(\"b\")]; x := own names[0]; }", &["a single element cannot be taken out of an array"]);
    let out = run_ok("string[2] fn make() { return [\"a\", \"b\"]; } void fn main() { n := make(); x := own String::from(n[1]); println(\"{0}\", x); println(\"{0}\", n == [\"a\", \"b\"]); }");
    assert_eq!(out, "b\ntrue\n");
}

#[test]
fn arrays_in_structs_and_methods() {
    let out = run_ok("struct P { string name; i32[3] s; } impl P { void fn bump(mut this) { this.s[0] += 1; } } void fn main() { mut ps := own [P { name = \"a\", s = [1, 2, 3] }]; ps[0].bump(); ps[0].s[2] = 9; println(\"{0}\", ps[0].s); }");
    assert_eq!(out, "[2, 2, 9]\n");
}
