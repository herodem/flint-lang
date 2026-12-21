//! Tests of loops: `while`, `do ... while`, `for`, `break`, `continue`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_loop_test_{}_{n}.fl", std::process::id()));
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
fn loops_example_runs() {
    let out = run_ok(&example("loops.fl"));
    assert_eq!(out, "3\n2\n1\n3\n16\n4\n13\n1\n3\n9\n27\n81\n30\n8\n");
}

#[test]
fn for_counts() {
    let out = run_ok("void fn main() { for (mut i := 0; i < 3; i++) { println(\"{0}\", i); } }");
    assert_eq!(out, "0\n1\n2\n");
}

#[test]
fn for_with_typed_variable_and_compound_step() {
    let out = run_ok("void fn main() { for (mut i64 x = 1; x < 20; x *= 4) { println(\"{0}\", x); } }");
    assert_eq!(out, "1\n4\n16\n");
}

#[test]
fn for_with_outer_variable_and_empty_parts() {
    let src = r#"
void fn main() {
    mut i := 0;
    for (; i < 2; ) {
        i++;
    }
    for (i = 10; i < 12; i++) { println("{0}", i); }
    println("{0}", i);
}
"#;
    assert_eq!(run_ok(src), "10\n11\n12\n");
}

#[test]
fn continue_runs_the_step() {
    let src = r#"
void fn main() {
    mut count := 0;
    for (mut i := 0; i < 5; i++) {
        if (i == 2) { continue; }
        count++;
    }
    println("{0}", count);
}
"#;
    assert_eq!(run_ok(src), "4\n");
}

#[test]
fn break_leaves_only_the_inner_loop() {
    let src = r#"
void fn main() {
    for (mut a := 0; a < 3; a++) {
        for (mut b := 0; b < 10; b++) {
            if (b == 1) { break; }
            println("{0}", a * 10 + b);
        }
    }
}
"#;
    assert_eq!(run_ok(src), "0\n10\n20\n");
}

#[test]
fn while_with_break_and_continue() {
    let src = r#"
void fn main() {
    mut i := 0;
    while (true) {
        i++;
        if (i % 2 == 1) { continue; }
        if (i > 6) { break; }
        println("{0}", i);
    }
}
"#;
    assert_eq!(run_ok(src), "2\n4\n6\n");
}

#[test]
fn do_while_runs_at_least_once() {
    let src = r#"
void fn main() {
    mut i := 10;
    do {
        println("{0}", i);
        i++;
    } while (i < 5);
    mut j := 0;
    do {
        j++;
        if (j == 2) { continue; }
        if (j == 4) { break; }
        println("{0}", j);
    } while (j < 10);
}
"#;
    assert_eq!(run_ok(src), "10\n1\n3\n");
}

#[test]
fn endless_loop_counts_as_returning() {
    let src = r#"
i32 fn find(i32 limit) {
    for (mut i := 0; ; i++) {
        if (i * i > limit) { return i; }
    }
}
i32 fn count() {
    mut n := 0;
    while (true) {
        n++;
        if (n == 5) { return n; }
    }
}
void fn main() { println("{0}", find(10)); println("{0}", count()); }
"#;
    assert_eq!(run_ok(src), "4\n5\n");
}

#[test]
fn loop_with_break_does_not_count_as_returning() {
    check_err(
        "i32 fn f() { while (true) { break; } }\nvoid fn main() { println(\"{0}\", f()); }",
        &["must return a value of type `i32` on every path"],
    );
}

#[test]
fn return_inside_for_returns_from_the_function() {
    let src = r#"
i32 fn f() {
    for (mut i := 0; i < 10; i++) {
        if (i == 3) { return i; }
    }
    return -1;
}
void fn main() { println("{0}", f()); }
"#;
    assert_eq!(run_ok(src), "3\n");
}

#[test]
fn loop_variable_is_local_to_the_loop() {
    check_err(
        "void fn main() { for (mut i := 0; i < 3; i++) { } println(\"{0}\", i); }",
        &["`i`"],
    );
    // ...so the same name can be used again afterwards
    run_ok("void fn main() { for (mut i := 0; i < 1; i++) { } i := 5; println(\"{0}\", i); }");
}

#[test]
fn loop_variable_must_be_mut_to_change() {
    check_err(
        "void fn main() { for (i := 0; i < 3; i++) { } }",
        &["is not `mut`", "for (mut i := ...; ...; ...)"],
    );
}

#[test]
fn condition_must_be_bool() {
    check_err("void fn main() { for (mut i := 0; i; i++) { } }", &["bool"]);
    check_err("void fn main() { do { } while (1); }", &["bool"]);
}

#[test]
fn break_and_continue_outside_a_loop() {
    check_err("void fn main() { break; }", &["`break` can only be used inside a loop"]);
    check_err("void fn main() { continue; }", &["`continue` can only be used inside a loop"]);
    // a lambda is a function of its own: the loop around it does not count
    check_err(
        "void fn main() { while (true) { f := void fn() => { break; }; break; } }",
        &["`break` can only be used inside a loop"],
    );
}

#[test]
fn moving_in_a_loop_is_an_error() {
    check_err(
        r#"void fn take(own String s) { }
void fn main() {
    name := own String::from("Jan");
    for (mut i := 0; i < 2; i++) { take(own name); }
}"#,
        &["may have been given away", "earlier loop iteration"],
    );
}

#[test]
fn moving_then_break_is_fine_but_value_is_gone_after() {
    run_ok(
        r#"void fn take(own String s) { println("{0}", s); }
void fn main() {
    name := own String::from("Jan");
    while (true) { take(own name); break; }
}"#,
    );
    check_err(
        r#"void fn take(own String s) { }
void fn main() {
    name := own String::from("Jan");
    for (mut i := 0; i < 2; i++) { if (i == 1) { take(own name); break; } }
    println("{0}", name);
}"#,
        &["may have been given away"],
    );
}

#[test]
fn borrow_declared_in_loop_ends_with_the_round() {
    run_ok(
        r#"struct P { i32 x; }
void fn main() {
    mut a := own P { x = 1 };
    for (mut i := 0; i < 3; i++) {
        v := mut a;
        v.x++;
        if (i == 1) { continue; }
    }
    a.x = 0;
    println("{0}", a.x);
}"#,
    );
}

#[test]
fn borrow_kept_across_rounds_is_checked() {
    check_err(
        r#"struct P { i32 x; }
void fn main() {
    mut a := own P { x = 1 };
    mut b := own P { x = 2 };
    mut v := mut b;
    for (mut i := 0; i < 3; i++) {
        a.x = v.x;
        v = mut a;
    }
}"#,
        &["cannot change `a` because it is lent for changing"],
    );
}

#[test]
fn old_style_for_header_is_a_syntax_error() {
    check_err("void fn main() { for i in 0 { } }", &["for (start; condition; step)"]);
}
