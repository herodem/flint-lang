//! Tests of tuples, `Result`, `toString()` and `parse()`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_tr_test_{}_{n}.fl", std::process::id()));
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

// ----- tuples -------------------------------------------------------------

#[test]
fn tuples_example_runs() {
    assert_eq!(run_ok(&example("tuples.fl")), "3\n2\n1\n3\n(3, 1)\nEva is 21\n4\ntrue\n");
}

#[test]
fn tuple_return_and_destructuring() {
    let out = run_ok(r#"
        (i32, i32) fn divmod(i32 a, i32 b) { return (a / b, a % b); }
        void fn main() {
            q, r := divmod(7, 2);
            println("{0}", q); println("{0}", r);
            _, x := divmod(9, 4);
            println("{0}", x);
        }
    "#);
    assert_eq!(out, "3\n1\n1\n");
}

#[test]
fn tuple_element_access_and_change() {
    let out = run_ok(r#"
        void fn main() {
            mut t := ((1, 2), 3);
            t.0.1 = 9;
            t.1++;
            println("{0}", t.0.1); println("{0}", t);
        }
    "#);
    assert_eq!(out, "9\n((1, 9), 4)\n");
}

#[test]
fn tuple_of_copy_types_is_copied() {
    let out = run_ok(r#"
        void fn main() {
            t := (1, 2);
            mut w := t;
            w.0 = 5;
            println("{0}", t); println("{0}", w);
        }
    "#);
    assert_eq!(out, "(1, 2)\n(5, 2)\n");
}

#[test]
fn tuple_with_string_follows_ownership() {
    check_err(
        r#"void fn main() { s := own String::from("a"); t := own (s, 1); }"#,
        &["storing `s` here would give it away", "own s"],
    );
    check_err(
        r#"void fn main() { s := own String::from("a"); t := own (own s, 1); println("{0}", s); }"#,
        &["`s` was given away"],
    );
    check_err(
        r#"void fn main() { t := own (own String::from("a"), 1); a, b := t; }"#,
        &["storing `t` here would give it away"],
    );
    let out = run_ok(r#"
        void fn main() {
            t := own (own String::from("a"), 1);
            name, n := own t;
            println("{0}", name); println("{0}", n);
        }
    "#);
    assert_eq!(out, "a\n1\n");
}

#[test]
fn tuple_can_be_borrowed() {
    let out = run_ok(r#"
        void fn show((String, i32) p) { println("{0}", p.0); }
        void fn grow(mut (String, i32) p) { p.1 = p.1 + 1; }
        void fn main() {
            mut p := own (own String::from("Eva"), 20);
            show(p);
            grow(mut p);
            v := p;
            println("{0}", v.1);
        }
    "#);
    assert_eq!(out, "Eva\n21\n");
    check_err(
        r#"void fn main() { mut t := own (own String::from("a"), 1); v := mut t; v.1 = 5; println("{0}", t.1); println("{0}", v.1); }"#,
        &["cannot use `t` because it is lent for changing"],
    );
}

#[test]
fn tuple_with_move_type_is_returned_with_own() {
    check_err(
        r#"(String, i32) fn f() { return (own String::from("a"), 1); } void fn main() { }"#,
        &["returns a borrow"],
    );
    let out = run_ok(r#"
        own (String, i32) fn f() { return (own String::from("a"), 1); }
        void fn main() { t := own f(); println("{0}", t.0); }
    "#);
    assert_eq!(out, "a\n");
}

#[test]
fn tuple_errors() {
    check_err("void fn main() { q, r := (1, 2, 3); }", &["the tuple has 3 elements, but 2 names are given"]);
    check_err("void fn main() { t := (1, 2); println(\"{0}\", t.2); }", &["has no element `2`"]);
    check_err("void fn main() { x := 1; a, b := x; }", &["only a tuple can be taken apart"]);
    check_err("struct P { i32 x; } void fn f((P, i32) a, (P, i32) b) { println(\"{0}\", a < b); } void fn main() { }", &["operator `<` cannot be used"]);
    check_err("copy struct C { (i32, String) t; } void fn main() { }", &["which is not copy"]);
}

#[test]
fn tuple_in_struct_field() {
    let out = run_ok(r#"
        struct Line { (i32, i32) from; (i32, i32) to; }
        void fn main() {
            l := own Line { from = (0, 0), to = (3, 4) };
            println("{0}", l.to.0 + l.to.1);
        }
    "#);
    assert_eq!(out, "7\n");
}

// ----- toString / parse ---------------------------------------------------

#[test]
fn to_string_on_numbers_and_bool() {
    let out = run_ok(r#"
        void fn main() {
            x := 42;
            s := own x.toString();
            println("{0}", s + "!");
            println("{0}", 2.5.toString());
            println("{0}", true.toString());
            u8 b = 255;
            println("{0}", b.toString());
        }
    "#);
    assert_eq!(out, "42!\n2.5\ntrue\n255\n");
}

#[test]
fn no_implicit_conversion_between_number_and_text() {
    check_err("void fn main() { string s = 5; }", &["mismatched types", "toString()"]);
    check_err(r#"void fn main() { i32 x = "5"; }"#, &["mismatched types", "i32::parse(text)"]);
}

#[test]
fn parse_gives_result() {
    let out = run_ok(r#"
        void fn main() {
            println("{0}", i32::parse("42").or(0));
            println("{0}", i32::parse(" 7 ").or(0));
            println("{0}", i32::parse("abc").or(-1));
            println("{0}", u8::parse("300").isErr());
            println("{0}", u32::parse("-1").isErr());
            println("{0}", i64::parse("-9223372036854775808").or(0));
            println("{0}", f64::parse("2.5").or(0.0));
            println("{0}", bool::parse("true").or(false));
        }
    "#);
    assert_eq!(out, "42\n7\n-1\ntrue\ntrue\n-9223372036854775808\n2.5\ntrue\n");
}

#[test]
fn parse_error_message() {
    let out = run_ok(r#"
        void fn main() {
            match (i32::parse("abc")) {
                Ok(n) => { println("{0}", n); }
                Err(e) => { println("{0}", e); }
            }
            match (i8::parse("200")) {
                Ok(n) => { println("{0}", n); }
                Err(e) => { println("{0}", e); }
            }
        }
    "#);
    assert_eq!(out, "the text is not a valid i32\nthe number does not fit into i8\n");
}

#[test]
fn parse_only_for_numbers_and_bool() {
    check_err(r#"void fn main() { println("{0}", string::parse("1").isOk()); }"#, &["`string` has no function `parse`"]);
    check_err(r#"void fn main() { println("{0}", i32::read("1")); }"#, &["`i32` has no function `read`"]);
}

// ----- Result ---------------------------------------------------------------

#[test]
fn results_example_runs() {
    assert_eq!(
        run_ok(&example("results.fl")),
        "age: 42\nerror: the text is not a valid i32\n0\ntrue\nage cannot be negative\n3.14!\n"
    );
}

#[test]
fn result_value_cannot_be_used_directly() {
    check_err(r#"void fn main() { n := i32::parse("5") + 1; }"#, &["cannot apply `+`"]);
    check_err(r#"void fn main() { i32 n = i32::parse("5"); }"#, &["mismatched types", "handle it with `match`"]);
    check_err(r#"void fn main() { r := i32::parse("1"); println("{0}", r); }"#, &["`Result<i32, string>` does not have the trait `Printable`"]);
}

#[test]
fn ignored_result_is_an_error() {
    check_err(r#"void fn main() { i32::parse("5"); }"#, &["the error is not handled"]);
}

#[test]
fn match_must_handle_both_cases() {
    check_err(
        r#"void fn main() { match (i32::parse("1")) { Ok(n) => { println("{0}", n); } } }"#,
        &["must handle both `Ok` and `Err`"],
    );
    check_err(
        r#"void fn main() { match (i32::parse("1")) { Ok(n) => { } Some(e) => { } } }"#,
        &["unknown case `Some`"],
    );
    check_err("void fn main() { match (5) { Ok(n) => {} Err(e) => {} } }", &["`match` works on `Result` values"]);
}

#[test]
fn match_arms_count_for_return_and_moves() {
    let out = run_ok(r#"
        i32 fn sign(string s) {
            match (i32::parse(s)) {
                Ok(n) => { return n < 0 ? -1 : 1; }
                Err(_) => { return 0; }
            }
        }
        void fn main() { println("{0}", sign("-4")); println("{0}", sign("x")); }
    "#);
    assert_eq!(out, "-1\n0\n");
    check_err(
        r#"i32 fn f() { match (i32::parse("1")) { Ok(n) => { return n; } Err(e) => { println("{0}", e); } } } void fn main() { }"#,
        &["must return a value of type `i32` on every path"],
    );
    check_err(
        r#"void fn take(own String s) {}
           void fn main() {
               s := own String::from("x");
               match (i32::parse("1")) { Ok(n) => { take(own s); } Err(e) => { } }
               println("{0}", s);
           }"#,
        &["`s` may have been given away"],
    );
}

#[test]
fn match_uses_up_the_result() {
    check_err(
        r#"own Result<i32, String> fn f() { return Err(own String::from("x")); }
           void fn main() {
               r := own f();
               match (r) { Ok(n) => { } Err(e) => { } }
               println("{0}", r.isOk());
           }"#,
        &["`r` was given away"],
    );
}

#[test]
fn try_passes_the_error_on() {
    let out = run_ok(r#"
        Result<i32, string<'static>> fn sum(string a, string b) {
            x := try i32::parse(a);
            y := try i32::parse(b);
            return Ok(x + y);
        }
        Result<i32, string<'static>> fn total(string a, string b, string c) {
            s := try sum(a, b);
            return Ok(s + try i32::parse(c));
        }
        void fn main() {
            println("{0}", total("1", "2", "3").or(-1));
            match (total("1", "x", "3")) {
                Ok(v) => { println("{0}", v); }
                Err(e) => { println("{0}", e); }
            }
        }
    "#);
    assert_eq!(out, "6\nthe text is not a valid i32\n");
}

#[test]
fn try_needs_a_function_returning_result() {
    check_err(r#"void fn main() { n := try i32::parse("5"); }"#, &["`try` passes the error on to the caller"]);
    check_err(
        r#"own Result<i32, bool> fn f() { n := try i32::parse("5"); return Ok(n); } void fn main() { }"#,
        &["returns errors of type `bool`, not `string`"],
    );
}

#[test]
fn ok_and_err_need_a_known_result_type() {
    check_err("void fn main() { r := Ok(1); }", &["cannot tell which `Result` type"]);
    let out = run_ok(r#"
        void fn main() {
            Result<i32, string> r = Err("bad");
            println("{0}", r.or(3));
        }
    "#);
    assert_eq!(out, "3\n");
}

#[test]
fn result_with_move_type_inside() {
    let out = run_ok(r#"
        void fn main() {
            Result<String, string> r = own Ok(own String::from("a"));
            s := own r.or(own String::from("b"));
            println("{0}", s);
        }
    "#);
    assert_eq!(out, "a\n");
    check_err(
        r#"Result<i32, String> fn f() { return Ok(1); } void fn main() { }"#,
        &["Result<i32, String> fn"],
    );
}

#[test]
fn lambda_can_return_own_result() {
    let out = run_ok(r#"
        void fn main() {
            inc := Result<i32, string> fn(string s) => { v := try i32::parse(s); return Ok(v + 1); };
            println("{0}", inc("9").or(0));
            println("{0}", inc("?").or(0));
        }
    "#);
    assert_eq!(out, "10\n0\n");
}
