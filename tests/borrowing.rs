//! End-to-end tests: run the `flint` binary on small programs.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_test_{}_{n}.fl", std::process::id()));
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

// ----- examples ---------------------------------------------------------------

#[test]
fn examples_run() {
    for (file, expected) in [
        ("hello.fl", "Hello, Flint!"),
        ("borrow.fl", "consumed Flint"),
        ("functions.fl", "ahoj"),
        ("operators.fl", "Flint!"),
        ("structs.fl", "klik"),
    ] {
        let out = run_ok(&example(file));
        assert!(out.contains(expected), "{file}: `{expected}` not in:\n{out}");
    }
}

#[test]
fn errors_example_reports_all() {
    let (ok, _, err) = flint("check", &example("errors.fl"));
    assert!(!ok);
    assert!(err.contains("16 error(s) found"), "{err}");
}

// ----- parameters -------------------------------------------------------------

#[test]
fn read_mut_own_parameters() {
    let out = run_ok(
        r#"
void fn show(string s) { println("{0}", s); }
void fn inc(mut i32 x) { x = x + 1; }
void fn take(own String s) { println("{0}", "took " + s); }
void fn main() {
    name := own String::from("Flint");
    show(name);
    show(name);
    mut c := 0;
    inc(mut c);
    inc(mut c);
    println("{0}", c);
    take(own name);
}
"#,
    );
    assert_eq!(out, "Flint\nFlint\n2\ntook Flint\n");
}

#[test]
fn mut_parameter_is_passed_on() {
    let out = run_ok(
        r#"
void fn twice(mut i32 x) { x += 1; more(mut x); }
void fn more(mut i32 x) { x++; }
void fn main() { mut n := 1; twice(mut n); println("{0}", n); }
"#,
    );
    assert_eq!(out, "3\n");
}

#[test]
fn missing_mut_at_call() {
    check_err(
        "void fn inc(mut i32 x) { x = x + 1; }\nvoid fn main() { mut c := 0; inc(c); }",
        &["must be marked `mut`", "write `mut c`"],
    );
}

#[test]
fn needless_markers_at_call() {
    check_err(
        "void fn show(string s) { println(\"{0}\", s); }\nvoid fn main() { n := own String::from(\"a\"); show(mut n); show(own n); }",
        &["only reads this argument; `mut` is not needed", "it does not take ownership"],
    );
}

#[test]
fn missing_own_at_call() {
    check_err(
        "void fn take(own String s) {}\nvoid fn main() { n := own String::from(\"a\"); take(n); }",
        &["takes ownership of this argument", "write `own n`"],
    );
}

#[test]
fn own_on_copy_type() {
    check_err("void fn f(own i32 x) {}\nvoid fn main() {}", &["`own` is not needed"]);
}

#[test]
fn read_parameter_cannot_be_assigned() {
    check_err(
        "void fn f(string s) { s = \"x\"; }\nvoid fn main() {}",
        &["read-only parameter", "mut string s"],
    );
}

#[test]
fn use_after_own() {
    check_err(
        "void fn take(own String s) {}\nvoid fn main() { n := own String::from(\"a\"); take(own n); println(\"{0}\", n); }",
        &["`n` was given away"],
    );
}

// ----- local borrows ------------------------------------------------------------

#[test]
fn local_read_borrow_ends_at_last_use() {
    let out = run_ok(
        r#"
void fn main() {
    mut text := own String::from("hi");
    view := text;
    println("{0}", view);
    text += "!";
    println("{0}", text);
}
"#,
    );
    assert_eq!(out, "hi\nhi!\n");
}

#[test]
fn local_read_borrow_blocks_changes() {
    check_err(
        "void fn main() { mut a := own String::from(\"x\"); v := a; a = own String::from(\"y\"); println(\"{0}\", v); }",
        &["cannot change `a` because it is borrowed"],
    );
}

#[test]
fn rebinding_needs_mut_on_the_left() {
    check_err(
        "void fn main() { mut a := \"x\"; mut b := \"y\"; v := mut a; v = mut b; }",
        &["cannot point `v` to something else because it is not `mut`"],
    );
}

#[test]
fn borrow_cannot_be_given_away() {
    check_err(
        "void fn take(own String s) {}\nvoid fn main() { s := own String::from(\"q\"); t := s; take(own t); }",
        &["cannot give away `t`: it is only borrowed", "t.copy()"],
    );
}

#[test]
fn copy_makes_an_owned_value() {
    let out = run_ok(
        r#"
void fn take(own String s) { println("{0}", s); }
void fn main() { s := own String::from("q"); t := s; take(own t.copy()); println("{0}", s); }
"#,
    );
    assert_eq!(out, "q\nq\n");
}

#[test]
fn same_variable_lent_twice_for_changing() {
    check_err(
        "void fn both(mut i32 a, mut i32 b) {}\nvoid fn main() { mut n := 1; both(mut n, mut n); }",
        &["already lent for changing"],
    );
}

// ----- structs and methods --------------------------------------------------------

#[test]
fn methods_and_borrowed_fields() {
    let out = run_ok(
        r#"
struct Box { string label; i32 n; }
impl Box {
    i32 fn get(this) { return this.n; }
    void fn bump(mut this) { this.n++; }
    string fn label_of(this) { return this.label; }
}
void fn fill(mut Box b) { b.bump(); b.label = "filled"; }
void fn main() {
    mut b := own Box { label = "x", n = 1 };
    fill(mut b);
    println("{0}", b.get());
    l := b.label_of();
    println("{0}", l);
}
"#,
    );
    assert_eq!(out, "2\nfilled\n");
}

#[test]
fn read_this_cannot_change() {
    check_err(
        "struct P { i32 a; }\nimpl P { void fn set(this) { this.a = 1; } }\nvoid fn main() {}",
        &["`this` is a read-only parameter", "mut this"],
    );
}

#[test]
fn own_this_gives_the_receiver_away() {
    check_err(
        r#"
struct P { i32 a; string n; }
impl P { i32 fn eat(own this) { return this.a; } }
void fn main() { p := own P { a = 1, n = "x" }; p.eat(); p.eat(); }
"#,
        &["`p` was given away"],
    );
}

#[test]
fn struct_field_needs_owned_value() {
    check_err(
        "struct P { String n; }\nvoid fn main() { a := own String::from(\"x\"); p := own P { n = a }; }",
        &["storing `a` here would give it away", "own a"],
    );
}

// ----- returning borrows -------------------------------------------------------------

#[test]
fn returning_a_borrow() {
    let out = run_ok(
        r#"
'a string fn longer('a string a, 'a string b) {
    if (a > b) { return a; }
    return b;
}
void fn main() { x := "apple"; y := "pear"; println("{0}", longer(x, y)); }
"#,
    );
    assert_eq!(out, "pear\n");
}

#[test]
fn returning_a_borrow_of_a_local() {
    check_err(
        "struct P { i32 x; }\nP fn bad(P a) { b := own P { x = 1 }; return b; }\nvoid fn main() {}",
        &["cannot return a borrow of local variable `b`"],
    );
}

#[test]
fn returning_a_borrowed_parameter_as_owned() {
    check_err(
        "own String fn f(String s) { return s; }\nvoid fn main() {}",
        &["only borrowed", "own s.copy()", "remove `own` from the return type"],
    );
}

// ----- simple (copy) types are never borrowed -----------------------------------------

#[test]
fn simple_values_are_copied() {
    let out = run_ok(
        r#"
void fn inc(mut i32 x) { x = x + 1; }
void fn main() { mut c := 1; v := c; inc(mut c); println("{0}", v); println("{0}", c); }
"#,
    );
    assert_eq!(out, "1\n2\n");
}

#[test]
fn simple_values_cannot_be_borrowed_locally() {
    check_err(
        "void fn main() { mut c := 0; v := mut c; }",
        &["always copied; it cannot be borrowed"],
    );
}

#[test]
fn simple_values_returned_as_borrow_need_no_marker_at_return() {
    // `mut i32 fn` returns the place of a number (for `indexMut` / `derefMut`);
    // `return` does not repeat the `mut` the signature already says.
    check_err(
        "struct B { i32 n; }\nimpl B { mut i32 fn nOf(mut this) { return mut this.n; } }\nvoid fn main() {}",
        &["`mut` is not written at `return`", "write `return this.n;`"],
    );
    check_err(
        "struct B { i32 n; }\nimpl B { mut i32 fn nOf(mut this) { return 5; } }\nvoid fn main() {}",
        &["this function returns a borrow, but this is a new value", "return this.values[i];"],
    );
}

// ----- `=` changes only the variable itself ----------------------------------------

#[test]
fn assignment_never_overwrites_the_borrowed_value() {
    let out = run_ok(
        r#"
void fn main() {
    mut a := own String::from("A");
    b := own String::from("B");
    mut v := mut a;
    v = b;              // now borrows b for reading
    println("{0}", v);
    v = own b.copy();   // now owns a copy
    v += "!";
    println("{0}", v);
    v = own b.copy();
    println("{0}", v);
    println("{0}", a);           // never touched
    a = own v;          // the owner itself can get a new value
    println("{0}", a);
}
"#,
    );
    assert_eq!(out, "B\nB!\nB\nA\nB\n");
}

#[test]
fn fields_change_through_a_borrow() {
    let out = run_ok(
        r#"
struct P { string name; i32 a; }
void fn main() {
    mut p := own P { name = "x", a = 1 };
    mut q := mut p;
    q.a = 5;
    q = own P { name = "new", a = 9 };
    println("{0}", p.a);
    println("{0}", q.name);
}
"#,
    );
    assert_eq!(out, "5\nnew\n");
}

#[test]
fn mut_parameter_assignment_reaches_the_caller() {
    let out = run_ok(
        r#"
struct P { string name; }
void fn reset(mut P p) { p = own P { name = "reset" }; }
void fn main() { mut p := own P { name = "x" }; reset(mut p); println("{0}", p.name); }
"#,
    );
    assert_eq!(out, "reset\n");
}

#[test]
fn reassigning_needs_mut_on_the_left() {
    check_err(
        "void fn main() { mut a := \"x\"; b := \"y\"; v := mut a; v = b; }",
        &["cannot point `v` to something else because it is not `mut`"],
    );
}

#[test]
fn read_borrow_cannot_change_fields() {
    check_err(
        "struct P { i32 a; }\nvoid fn main() { p := own P { a = 1 }; v := p; v.a = 2; }",
        &["`v` is a read-only borrow"],
    );
}

#[test]
fn borrow_from_a_mut_borrow_blocks_changes() {
    check_err(
        "struct P { i32 a; }\nvoid fn main() { mut p := own P { a = 1 }; v := mut p; w := v; v.a = 2; println(\"{0}\", w.a); }",
        &["cannot change `v` because it is borrowed"],
    );
}

#[test]
fn maybe_borrowed_after_branch_cannot_be_given_away() {
    check_err(
        r#"
void fn take(own String s) {}
void fn main() { b := own String::from("b"); mut c := own String::from("c"); if (true) { c = b; } take(own c); }
"#,
        &["cannot give away `c`: it is only borrowed"],
    );
}

// ----- what functions return ------------------------------------------------------

#[test]
fn own_functions_and_borrowing_functions() {
    let out = run_ok(
        r#"
struct Player { String name; i32 score; }
own Player fn create(string name) { return Player { name = own String::from(name), score = 0 }; }
'a Player fn best('a Player a, 'a Player b) {
    if (a.score > b.score) { return a; }
    return b;
}
'a mut Player fn pick('a mut Player a, 'a mut Player b, bool first) {
    if (first) { return a; }
    return b;
}
void fn main() {
    mut jan := own create("Jan");
    mut eva := own create("Eva");
    eva.score = 5;
    w := best(jan, eva);
    println("{0}", w.name);
    p := mut pick(mut jan, mut eva, true);
    p.score = 10;
    println("{0}", jan.score);
    println("{0}", best(jan, eva).name);
}
"#,
    );
    assert_eq!(out, "Eva\n10\nJan\n");
}

#[test]
fn call_of_own_function_must_be_marked() {
    check_err(
        "struct P { string n; }\nown P fn create() { return P { n = \"a\" }; }\nvoid fn main() { a := create(); b := own String::from(\"x\"); c := b.copy(); }",
        &["`create(...)` gives a new value, so the call must be marked `own`", "write `own b.copy()`"],
    );
}

#[test]
fn own_on_a_borrowing_function_is_an_error() {
    check_err(
        "struct P { string n; }\nP fn same(P a) { return a; }\nvoid fn main() { a := own P { n = \"a\" }; b := own same(a); }",
        &["returns a borrow, not a new value"],
    );
}

#[test]
fn mut_result_must_be_marked() {
    check_err(
        "struct P { string n; }\nmut P fn pick(mut P a) { return a; }\nvoid fn main() { mut a := own P { n = \"a\" }; b := pick(mut a); }",
        &["must be marked `mut`", "write `mut pick(...)`"],
    );
}

#[test]
fn borrowing_function_cannot_return_a_new_value() {
    check_err(
        "struct P { string n; }\nP fn make(P a) { return P { n = \"b\" }; }\nvoid fn main() {}",
        &["returns a borrow, but this is a new value", "own P fn"],
    );
}

#[test]
fn borrowing_function_needs_a_borrowed_parameter() {
    check_err(
        "struct P { string n; }\nP fn make() { return P { n = \"b\" }; }\nvoid fn main() {}",
        &["the function has nothing borrowed", "own P fn make"],
    );
}

#[test]
fn read_only_uses_need_no_marker() {
    let out = run_ok(
        r#"
own String fn shout(string s) { return s + "!"; }
void fn show(string s) { println("{0}", s); }
void fn main() { show(shout("hi")); println("{0}", shout("hey")); }
"#,
    );
    assert_eq!(out, "hi!\nhey!\n");
}

// ----- old syntax ------------------------------------------------------------------

#[test]
fn old_syntax_is_explained() {
    check_err(
        r#"
void fn f(&string s) { println("{0}", *s); }
void fn main() { n := "a"; f(&n); x := @n; }
"#,
        &[
            "Flint has no `&` / `&mut` in types",
            "`*` reads through a pointer, but `s` is `string`",
            "`&` makes a raw pointer; to lend a value write just its name",
            "write `own n`",
        ],
    );
}
