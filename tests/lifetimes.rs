//! Tests of `string` as a copied view and of what a value borrows (hidden lifetimes).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_lifetimes_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(cmd.split(' '))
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
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let out = run_ok(src);
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, native, err) = flint("run", src);
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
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

// ----- `string` is copied like Rust's `&str` --------------------------------

#[test]
fn string_is_copied() {
    let out = run_both(
        r#"
copy struct Tok { string text; i32 n; }
static string W = "static";
string fn get() { return W; }
void fn main() {
    a := "x";
    b := a;
    println("{0}", a + b);
    t := Tok { text = "t", n = 1 };
    u := t;
    println("{0}", t.text + u.text);
    p := (1, "pair");
    q := p;
    println("{0}", p.1 + q.1);
    println("{0}", get());
}
"#,
    );
    assert_eq!(out, "xx\ntt\npairpair\nstatic\n");
    check_err("void fn main() { a := own \"x\"; }", &["`own` is not needed"]);
    // Like a number, a `string` variable is not borrowed for changing (yet).
    check_err(
        "void fn main() { mut string s = \"a\"; mut t := mut s; }",
        &["`s` is `string`, which is always copied; it cannot be borrowed", "`s = \"...\";`"],
    );
}

// ----- a result borrows what the call was given (lifetime elision) ----------

#[test]
fn result_borrows_the_argument() {
    let out = run_both(
        r#"
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    t := view(s);
    println("{0}", t);
    drop(own s);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    t := view(s);
    drop(own s);
    println("{0}", t);
}
"#,
        &["cannot give away `s` because it is borrowed"],
    );
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    mut s := own String::from("ahoj");
    t := view(s);
    s.append("!");
    println("{0}", t);
}
"#,
        &["because it is borrowed"],
    );
}

#[test]
fn result_of_a_method_borrows_this() {
    check_err(
        r#"
struct Doc { String text; }
impl Doc { string fn title(this, string sep) { return this.text; } }
void fn main() {
    mut d := own Doc { text = own String::from("a") };
    t := d.title(" ");
    d.text = own String::from("b");
    println("{0}", t);
}
"#,
        &["because it is borrowed"],
    );
    check_err(
        "struct Doc { String text; }\nimpl Doc { string fn title(this, string sep) { return sep; } }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `sep`", "tied to `this`", "own String fn"],
    );
}

#[test]
fn text_of_a_local_cannot_be_returned() {
    check_err(
        r#"
string fn view(string s) { return s; }
string fn make() {
    s := own String::from("a");
    return view(s);
}
void fn main() { }
"#,
        &["cannot return text borrowed from the local variable `s`"],
    );
    check_err(
        r#"
string fn view(string s) { return s; }
string fn pick(string a) {
    s := own String::from("a");
    return view(s);
}
void fn main() { }
"#,
        &["cannot return text borrowed from the local variable `s`"],
    );
}

#[test]
fn borrow_cannot_outlive_a_block() {
    check_err(
        r#"
string fn view(string s) { return s; }
void fn main() {
    mut t := "lit";
    {
        s := own String::from("ahoj");
        t = view(s);
    }
    println("{0}", t);
}
"#,
        &["`t` borrows `s`, which no longer exists"],
    );
}

// ----- structs and collections with borrowed text ---------------------------

#[test]
fn struct_with_text_borrows_its_source() {
    let out = run_both(
        r#"
struct Tok { string text; i32 n; }
own Tok fn mk(string s) { return Tok { text = s, n = 1 }; }
void fn main() {
    s := own String::from("ahoj");
    t := own mk(s);
    println("{0}", t.text);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
struct Tok { string text; i32 n; }
own Tok fn mk(string s) { return Tok { text = s, n = 1 }; }
void fn main() {
    mut t := own Tok { text = "x", n = 0 };
    {
        s := own String::from("ahoj");
        t = own mk(s);
    }
    println("{0}", t.text);
}
"#,
        &["`t` borrows `s`, which no longer exists"],
    );
}

#[test]
fn list_keeps_what_its_values_borrow() {
    let out = run_both(
        r#"
use std::heap::List;
struct Tok { string text; }
string fn view(string s) { return s; }
void fn main() {
    s := own String::from("ahoj");
    mut l := own List<Tok>::new();
    l.push(own Tok { text = view(s) });
    t := own l.remove(0);
    println("{0}", l.len());
    println("{0}", t.text);
}
"#,
    );
    assert_eq!(out, "0\nahoj\n");
    check_err(
        r#"
use std::heap::List;
struct Tok { string text; }
string fn view(string s) { return s; }
void fn main() {
    mut l := own List<Tok>::new();
    {
        s := own String::from("ahoj");
        l.push(own Tok { text = view(s) });
    }
    println("{0}", l.len());
}
"#,
        &["`l` borrows `s`, which no longer exists"],
    );
}

// ----- lifetimes written out: `'a` ------------------------------------------

#[test]
fn written_lifetime_ties_the_result_to_one_parameter() {
    let out = run_both(
        r#"
'a string fn pick('a string text, string sep) { return text; }
void fn main() {
    s := own String::from("ahoj");
    mut sep := own String::from(",");
    t := pick(s, sep);
    sep.append("x");
    drop(own sep);
    println("{0}", t);
}
"#,
    );
    assert_eq!(out, "ahoj\n");
    check_err(
        r#"
'a string fn pick('a string text, string sep) { return text; }
void fn main() {
    s := own String::from("ahoj");
    t := pick(s, ",");
    drop(own s);
    println("{0}", t);
}
"#,
        &["cannot give away `s` because it is borrowed"],
    );
    check_err(
        "'a string fn pick('a string text, string sep) { return sep; }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `sep`", "`'a`"],
    );
    let out = run_ok(
        r#"
struct Pt { i32 x; }
'a mut Pt fn first('a mut Pt a, mut Pt b) { return a; }
void fn main() {
    mut p := own Pt { x = 1 };
    mut q := own Pt { x = 2 };
    r := mut first(mut p, mut q);
    q.x = 5;
    r.x = 3;
    println("{0}", p.x);
}
"#,
    );
    assert_eq!(out, "3\n");
}

#[test]
fn lifetime_of_a_struct_field() {
    let src = |sig: &str| {
        format!(
            r#"
struct Lexer {{ 'src string text; i32 pos; }}
impl Lexer {{
    {sig} fn next(mut this) {{
        if (this.pos > 0) {{ return None; }}
        this.pos += 1;
        return Some(this.text);
    }}
}}
string fn view(string s) {{ return s; }}
void fn main() {{
    src := own String::from("let x");
    mut lx := own Lexer {{ text = view(src), pos = 0 }};
    a := lx.next();
    b := lx.next();
    println("{{0}}", a);
    println("{{0}}", b);
}}
"#
        )
    };
    // The tokens borrow the text, not the lexer, which can go on.
    assert_eq!(run_both(&src("Option<'src string>")), "Some(let x)\nNone\n");
    // Without it the result is tied to `this` (Rust's elision).
    check_err(&src("Option<string>"), &["cannot lend `lx` for changing because it is already lent for changing"]);
    // What the method gives must really come from the text.
    check_err(
        r#"
struct L { String buf; 'src string text; }
impl L { Option<'src string> fn bad(this) { return Some(view(this.buf)); } }
string fn view(string s) { return s; }
void fn main() { }
"#,
        &["the result of this function cannot borrow from `this`"],
    );
}

#[test]
fn several_borrowed_parameters_need_a_lifetime() {
    check_err(
        "string fn longer(string a, string b) { return a; }\nvoid fn main() { }",
        &["it is not clear which parameter the result borrows from: `a`, `b`", "'a string fn longer('a string a, 'a string b)"],
    );
    check_err(
        "struct P { i32 x; }\nmut P fn pick(mut P a, mut P b) { return a; }\nvoid fn main() { }",
        &["it is not clear which parameter", "'a mut P fn pick('a mut P a, 'a mut P b)"],
    );
    // Only text that lives for the whole program: `'static`.
    let out = run_both(
        r#"
Result<i32, 'static string> fn sum(string a, string b) {
    if (a == "") { return Err("empty"); }
    return Ok(1);
}
void fn main() {
    println("{0}", sum("", "x").or(-1));
    println("{0}", sum("a", "x").or(-1));
}
"#,
    );
    assert_eq!(out, "-1\n1\n");
    check_err(
        "Result<i32, 'static string> fn f(string a, string b) { return Err(a); }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `a`"],
    );
    // A result that borrows nothing needs no lifetime.
    run_ok("bool fn same(string a, string b) { return a == b; }\nvoid fn main() { println(\"{0}\", same(\"a\", \"a\")); }");
}

#[test]
fn lifetime_mistakes() {
    check_err("'b string fn one('b string x, 'c string y) { return x; }\nvoid fn main() { }", &["the lifetime `'c` is used only once in this signature"]);
    check_err("'a i32 fn num('a string x) { return 1; }\nvoid fn main() { }", &["the lifetime `'a` stands on `i32`, which borrows nothing"]);
    check_err("struct P { 'a i32 x; }\nvoid fn main() { }", &["the lifetime `'a` stands on `i32`, which borrows nothing"]);
    check_err("struct Pt { i32 x; }\nvoid fn f(mut 'a Pt p) { }\nvoid fn main() { }", &["write the lifetime before `mut`", "`'a mut Pt`"]);
    check_err("struct Pt { string s; }\n'a own Pt fn g('a string s) { return Pt { s = s }; }\nvoid fn main() { }", &["write the lifetime after `own`: `own 'a Pt`"]);
    // A local may name a lifetime too; `'a'` stays a character.
    let out = run_ok("void fn main() { mut 'a string s = \"x\"; c := 'a'; println(\"{0}\", s); println(\"{0}\", c); }");
    assert_eq!(out, "x\na\n");
}
