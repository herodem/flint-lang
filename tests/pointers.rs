//! Tests of raw pointers (`&x`, `*p`, `*const T`, `*mut T`) and `unsafe` blocks.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_ptr_test_{}_{n}.fl", std::process::id()));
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
    let out = {
        let (ok, out, err) = flint("run --interp", src);
        assert!(ok, "program failed:\n{err}");
        out
    };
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

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

fn run_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("run --interp", src);
    assert!(!ok, "program succeeded, expected a runtime error: {expected:?}");
    assert!(err.contains("Runtime error"), "expected a runtime error:\n{err}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

#[test]
fn pointers_example_runs() {
    assert_eq!(
        run_ok(&example("pointers.fl")),
        "11\n[7, 7, 7, 7]\n15\n9\n42\ntrue\n2\n[0, 0, 9, 0, 0, 0, 0, 0]\ntrue\n"
    );
}

// ----- reading and writing --------------------------------------------------------

#[test]
fn read_and_write_through_pointers() {
    let out = run_ok(
        r#"
void fn main() {
    mut x := 5;
    *const i32 p = &x;
    *mut i32 q = &mut x;
    unsafe {
        println("{0}", *p);
        *q = 10;
        *q += 1;
        (*q)++;
        ++(*q);
    }
    println("{0}", x);
}
"#,
    );
    assert_eq!(out, "5\n13\n");
}

#[test]
fn inferred_pointer_variables() {
    let out = run_ok(
        r#"
void fn main() {
    mut x := 1;
    p := &raw mut x;
    unsafe { *p = 2; }
    q := p;
    unsafe { println("{0}", *q); }
}
"#,
    );
    assert_eq!(out, "2\n");
}

#[test]
fn deref_needs_unsafe() {
    check_err(
        "void fn main() { mut x := 1; p := &raw mut x; println(\"{0}\", *p); *p = 2; }",
        &["only allowed inside `unsafe { ... }`", "outside of `unsafe`"],
    );
}

#[test]
fn deref_of_a_non_pointer_is_explained() {
    check_err(
        "void fn main() { x := 1; unsafe { println(\"{0}\", *x); } }",
        &["`*` reads through a pointer, but `x` is `i32`, not a pointer"],
    );
}

#[test]
fn address_of_a_temporary_is_an_error() {
    check_err(
        "i32 fn one() { return 1; }\nvoid fn main() { *const i32 p = &one(); q := &raw const (1 + 2); }",
        &["`&` needs a variable, a field or an array element", "store the value in a variable first"],
    );
}

#[test]
fn pointers_cannot_be_printed() {
    check_err("void fn main() { x := 1; println(\"{0}\", &raw const x); }", &["does not have the trait `Printable`"]);
}

// ----- `*mut` (data) and `mut` in front (the variable) ---------------------------

#[test]
fn read_only_pointer_cannot_write() {
    check_err(
        "void fn main() { mut x := 1; p := &raw const x; unsafe { *p = 2; } }",
        &["cannot write through `p`: it is a read-only pointer `*const i32`", "`*mut i32 p = &mut x;`"],
    );
}

#[test]
fn writable_address_needs_mut_variable() {
    check_err(
        "void fn main() { y := 1; p := &raw mut y; }",
        &["cannot take a writable address `&raw mut y` because `y` is not `mut`"],
    );
}

#[test]
fn the_type_decides() {
    // `*const i32` only reads, even when made with `&mut`.
    check_err(
        "void fn main() { mut x := 1; *const i32 p = &mut x; unsafe { *p = 7; } }",
        &["cannot write through `p`: it is a read-only pointer `*const i32`"],
    );
    check_err(
        "void fn main() { mut x := 1; *mut i32 q = &x; }",
        &["this pointer is read-only, but data must be written through it here", "write `&mut x`"],
    );
    let out = run_ok("void fn main() { mut x := 1; *mut i32 q = &mut x; unsafe { *q = 7; } println(\"{0}\", x); }");
    assert_eq!(out, "7\n");
}

#[test]
fn repointing_needs_mut_in_front() {
    check_err(
        "void fn main() { mut x := 1; mut y := 2; *mut i32 p = &mut x; p = &mut y; }",
        &["cannot assign to `p` because it is not `mut`"],
    );
    let out = run_ok(
        r#"
void fn main() {
    mut x := 1;
    mut y := 2;
    mut *const i32 r = &x;
    r = &y;
    unsafe { println("{0}", *r); }
    mut *mut i32 w = &mut x;
    w = &mut y;
    unsafe { *w = 9; }
    println("{0}", x);
    println("{0}", y);
}
"#,
    );
    assert_eq!(out, "2\n1\n9\n");
    check_err(
        "void fn main() { mut x := 1; y := 2; mut *mut i32 r = &mut x; r = &y; }",
        &["this pointer is read-only, but data must be written through it here", "write `&mut y`"],
    );
}

#[test]
fn old_postfix_syntax_is_explained() {
    check_err(
        "struct S { u8* mut data; }\nu8* fn f(u8[] s) { return &s[0]; }\nvoid fn main() { mut x := 1; mut i32* p = &x; u32* mut r = (u32* mut)0x4000; i32** pp = &p; }",
        &[
            "a pointer type is now written `*const T` (read only) or `*mut T` (the data may be written)",
            "write `*mut u8`",
            "write `*const u8`",
            "write `mut *const i32`",
            "write `*mut u32`",
            "write `*mut u32`",
            "write `*const *const i32`",
        ],
    );
}

#[test]
fn old_qualified_syntax_is_explained() {
    // Every place where a pointer type can stand, with exactly one error each.
    let new = "is now written `*const T` (read only) or `*mut T`";
    for (src, hint) in [
        ("void fn main() { x := 1; const* const i32 p = &x; }", "write `*const i32`"),
        ("void fn main() { mut x := 1; mut* mut i32 p = &mut x; }", "write `mut *mut i32`"),
        ("void fn main() { mut* const i32 p; }", "write `mut *const i32`"),
        ("void fn main() { mut const* const i32 p; }", "write `mut *const i32`"),
        ("void fn f(const* mut u8 p) { }\nvoid fn main() { }", "write `*mut u8`"),
        ("void fn f(mut* mut u8 p) { }\nvoid fn main() { }", "write `mut *mut u8`"),
        ("void fn f(const* mut* const u8 p) { }\nvoid fn main() { }", "write `*mut *const u8`"),
        ("extern \"C\" void fn f(const* mut void p);\nvoid fn main() { }", "write `*mut void`"),
        ("struct S { mut* mut u8 data; }\nvoid fn main() { }", "write `*mut u8`"),
        ("const* mut u8 fn f(mut u8[] s) { return &mut s[0]; }\nvoid fn main() { }", "write `*mut u8`"),
        ("const const* mut u32 R = (*mut u32)0x40;\nvoid fn main() { }", "write `*mut u32`"),
        ("static mut mut* mut u8 G = (*mut u8)0;\nvoid fn main() { }", "write `mut *mut u8`"),
        ("void fn main() { x := (const* mut u32)0x40; }", "write `*mut u32`"),
        ("void fn main() { o := Option<const* const i32>::None; }", "write `*const i32`"),
    ] {
        let (ok, _, err) = flint("check", src);
        assert!(!ok, "accepted: {src}");
        assert!(err.contains(new) && err.contains(hint) && err.contains("1 error(s) found"), "{src}\n{err}");
    }
}

#[test]
fn a_space_after_the_star_is_an_error() {
    for (src, hint) in [
        ("void fn main() { x := 1; * const i32 p = &x; }", "write `*const i32`"),
        ("void fn main() { mut x := 1; mut * mut i32 p = &mut x; }", "write `mut *mut i32`"),
        ("struct S { * mut* const u8 data; }\nvoid fn main() { }", "write `*mut *const u8`"),
        ("const * const T fn nul<T>() { unsafe { return (*const T)0; } }\nvoid fn main() { }", "write `*const T`"),
        ("void fn main() { x := (* mut u32)0x40; }", "write `*mut u32`"),
    ] {
        let (ok, _, err) = flint("check", src);
        assert!(!ok, "accepted: {src}");
        assert!(err.contains("without a space") && err.contains(hint) && err.contains("1 error(s) found"), "{src}\n{err}");
    }
}

#[test]
fn const_alone_is_the_keyword() {
    let out = run_ok(
        r#"
const *const u32 REG = (*const u32)0x40;
const *const T fn nul<T>() { unsafe { return (*const T)0; } }
i32 fn get(*const *const i32 pp) { unsafe { return **pp; } }
void fn main() {
    const *mut u32 LOCAL = (*mut u32)0x44;
    println("{0}", REG + 1 == LOCAL);
    println("{0}", nul<u8>() == (*const u8)0);
    mut x := 3;
    mut y := 5;
    mut *mut i32 p = &mut x;
    mut *mut *mut i32 pp = &mut p;
    unsafe { *pp = &mut y; **pp = 7; }
    println("{0} {1}", x, y);
    *const*const i32 q = pp;
    println("{0}", get(q) * x);
    p = &mut x;
    println("{0}", get(q));
}
"#,
    );
    assert_eq!(out, "true\ntrue\n3 7\n21\n3\n");
}

#[test]
fn mut_in_front_is_only_for_variables_and_parameters() {
    check_err(
        "struct S { mut *const u8 data; }\nmut *const u8 fn f(mut u8[] s) { return &mut s[0]; }\nvoid fn main() { }",
        &[
            "`mut` in front of a pointer type is written only on a variable or a parameter",
            "a returned pointer is always a copy, so it cannot be `mut`",
            "write `*const u8`; the caller decides with its own variable (`mut *const u8 p = f();`)",
        ],
    );
}

#[test]
fn pointee_needs_const_or_mut() {
    check_err(
        "void fn main() { x := 1; const* i32 p = &x; }",
        &["write `*const i32` (read only) or `*mut i32` (may be written)"],
    );
    check_err(
        "void fn main() { x := 1; *mut * i32 p = &x; }",
        &["write `*const i32` (read only) or `*mut i32` (may be written)"],
    );
    check_err(
        "void fn main() { x := 1; mut* i32 p = &x; }",
        &["write `*const i32` (read only) or `*mut i32` (may be written)"],
    );
}

// ----- parameters, fields, return types ------------------------------------------

#[test]
fn writable_pointer_parameter() {
    let out = run_ok(
        r#"
void fn fill(*mut u8 buf, i32 n, u8 v) {
    mut *mut u8 p = buf;
    unsafe {
        for (mut i := 0; i < n; i++) {
            *p = v;
            p = p + 1;
        }
    }
}
void fn main() {
    mut u8[3] data = [0; 3];
    fill(&mut data[0], 3, 5);
    println("{0}", data);
}
"#,
    );
    assert_eq!(out, "[5, 5, 5]\n");
}

#[test]
fn read_only_address_to_writable_parameter_is_an_error() {
    check_err(
        "void fn set(*mut i32 p) { unsafe { *p = 1; } }\nvoid fn main() { mut x := 0; set(&x); }",
        &["this pointer is read-only, but data must be written through it here", "write `&mut x`"],
    );
}

#[test]
fn writable_address_to_read_parameter_is_fine() {
    let out = run_ok(
        "i32 fn get(*const i32 p) { unsafe { return *p; } }\nvoid fn main() { mut x := 4; println(\"{0}\", get(&mut x)); }",
    );
    assert_eq!(out, "4\n");
}

#[test]
fn read_parameter_cannot_write() {
    check_err(
        "void fn set(*const i32 p) { unsafe { *p = 1; } }\nvoid fn main() { }",
        &["cannot write through `p`", "declare the parameter as `*mut i32 p`"],
    );
}

#[test]
fn mut_pointer_parameter_does_not_write_data() {
    check_err(
        "void fn fill(mut *const u8 buf) { unsafe { *buf = 1; } }\nvoid fn main() { mut u8 b = 0; fill(&mut b); }",
        &[
            "the `mut` in front only lets `buf` itself move",
            "`mut *mut u8 buf`",
        ],
    );
}

#[test]
fn pointer_parameter_cannot_be_repointed() {
    check_err(
        "void fn walk(*mut u8 buf) { buf = buf + 1; buf++; }\nvoid fn main() { }",
        &["cannot assign to `buf`: `buf` is a read-only parameter", "declare `mut *mut u8 buf`", "`&mut *mut u8 buf`"],
    );
}

/// Like in Rust: `mut` in front of a pointer or a borrow is about the parameter
/// itself, a variable of the function; `&mut` lends the caller's pointer.
#[test]
fn mut_pointer_parameter_is_a_variable_of_the_function() {
    let out = run_both(
        r#"
static mut i32[3] DATA = [1, 2, 3];
struct P { i32 x; }
i32 fn walk(mut *const i32 p) { p++; p = p + 1; unsafe { return *p; } }
void fn next(&mut *const i32 p) { *p = *p + 1; }
void fn point(&mut *mut i32 out) { *out = &raw mut DATA[2]; }
i32 fn last(mut &i32 r, &i32 other) { a := *r; r = other; return a * 10 + *r; }
void fn both(mut &mut P p, &mut P q) { p.x = 5; p = q; p.x = 6; }
void fn main() {
    mut *const i32 p;
    p = &raw const DATA[0];
    println("{0}", walk(p));
    unsafe { println("{0}", *p); }
    next(&mut p);
    next(&mut p);
    unsafe { println("{0}", *p); }
    mut x := 0;
    mut *mut i32 w = &mut x;
    point(&mut w);
    unsafe { *w = 30; }
    unsafe { println("{0}", DATA); }
    println("{0}", last(&1, &2));
    mut a := own P { x = 1 };
    mut b := own P { x = 2 };
    both(&mut a, &mut b);
    println("{0} {1}", a.x, b.x);
}
"#,
    );
    assert_eq!(out, "3\n1\n3\n[1, 2, 30]\n12\n5 6\n");
    // What the parameter was pointed to may end sooner than what the caller gave.
    check_err(
        "struct P { i32 x; }\n&'a P fn f(mut &'a P p) { q := own P { x = 1 }; p = &q; return p; }\nvoid fn main() { }",
        &["`q`"],
    );
    check_err(
        "struct P { i32 x; }\n&'a P fn f(mut &'a P p, &P q) { p = q; return p; }\nvoid fn main() { }",
        &["the result of this function cannot borrow from `q`"],
    );
}

#[test]
fn own_pointer_is_an_error() {
    check_err("void fn f(own *const i32 p) { }\nvoid fn main() { }", &["`own` cannot be used on a pointer"]);
}

#[test]
fn struct_fields_and_return_types() {
    let out = run_ok(
        r#"
struct Buf {
    *mut u8 data;
    *const u8 view;
}
*mut u8 fn first(mut u8[] s) { return &mut s[0]; }
void fn main() {
    mut u8[3] raw = [1, 2, 3];
    b := own Buf { data = &mut raw[0], view = &raw[1] };
    unsafe {
        *(b.data + 2) = 9;
        println("{0}", *b.view);
    }
    *mut u8 g = first(mut raw);
    unsafe { *g = 4; }
    println("{0}", raw);
}
"#,
    );
    assert_eq!(out, "2\n[4, 2, 9]\n");
    check_err(
        "struct S { *mut i32 w; }\nvoid fn main() { x := 1; s := own S { w = &x }; }",
        &["this pointer is read-only, but data must be written through it here"],
    );
}

#[test]
fn function_types_with_pointers() {
    let out = run_ok(
        r#"
void fn main() {
    mut u8[2] raw = [1, 2];
    void fn(*mut u8) zero = void fn(*mut u8 p) => { unsafe { *p = 0; } };
    zero(&mut raw[1]);
    println("{0}", raw);
}
"#,
    );
    assert_eq!(out, "[1, 0]\n");
}

// ----- structs, arrays, arithmetic --------------------------------------------------

#[test]
fn pointers_to_struct_fields_and_methods() {
    let out = run_ok(
        r#"
struct P { i32 x; i32 y; }
impl P {
    i32 fn sum(this) { return this.x + this.y; }
    void fn bump(mut this) { this.x++; }
}
void fn main() {
    mut a := own P { x = 1, y = 2 };
    *mut P pa = &mut a;
    *mut i32 py = &mut a.y;
    unsafe {
        (*pa).x = 10;
        *py = 20;
        (*pa).bump();
        println("{0}", (*pa).sum());
    }
    println("{0}", a.x);
}
"#,
    );
    assert_eq!(out, "31\n11\n");
    check_err(
        "struct P { i32 x; }\nimpl P { void fn bump(mut this) { this.x++; } }\nvoid fn main() { mut a := own P { x = 1 }; p := &raw const a; unsafe { (*p).bump(); } }",
        &["cannot write through `p`"],
    );
}

#[test]
fn pointer_arithmetic_in_arrays() {
    let out = run_ok(
        r#"
void fn main() {
    mut i32[5] a = [1, 2, 3, 4, 5];
    mut *mut i32 p = &mut a[1];
    unsafe {
        println("{0}", *(p + 2));
        *(p - 1) = 100;
        p += 3;
        println("{0}", *p);
        p--;
        println("{0}", *p);
    }
    println("{0}", a);
    println("{0}", p == &a[3]);
    println("{0}", p != &a[3]);
}
"#,
    );
    assert_eq!(out, "4\n5\n4\n[100, 2, 3, 4, 5]\ntrue\nfalse\n");
}

#[test]
fn pointers_into_2d_arrays_and_slices() {
    let out = run_ok(
        r#"
void fn main() {
    mut i32[2][3] m = [0; 2, 3];
    *mut i32 p = &mut m[1][0];
    unsafe { *(p + 2) = 7; }
    *const i32[3] row = &m[1];
    unsafe {
        println("{0}", (*row)[2]);
        println("{0}", (*row).len);
    }
    mut a := [1, 2, 3];
    s := mut a[1..2];
    q := &raw mut s[0];
    unsafe { *(q + 1) = 30; }
    println("{0}", a);
}
"#,
    );
    assert_eq!(out, "7\n3\n[1, 2, 30]\n");
}

#[test]
fn pointer_to_pointer_per_level() {
    let out = run_ok(
        r#"
static mut u8[3] POOL = [0; 3];
void fn setPtr(*mut *mut u8 pp) {
    unsafe {
        *pp = &raw mut POOL[2];
        **pp = 7;
    }
}
void fn main() {
    mut x := 3;
    mut *const i32 r = &x;
    *const *const i32 pp = &r;
    unsafe { println("{0}", **pp); }
    mut u8 b = 0;
    mut *mut u8 buf = &mut b;
    setPtr(&mut buf);
    unsafe { *buf += 1; }
    unsafe { println("{0}", POOL); }
}
"#,
    );
    assert_eq!(out, "3\n[0, 0, 8]\n");
    // The inner level must match: `mut *const u8` cannot be stored where `mut *mut u8` is expected.
    check_err(
        "void fn setPtr(*mut *mut u8 pp) { }\nvoid fn main() { u8 b = 0; mut *const u8 buf = &b; setPtr(&mut buf); }",
        &["expected `*mut *mut u8`, found `*mut *const u8`"],
    );
}

#[test]
fn wrong_pointer_operators() {
    check_err(
        "void fn main() { x := 1; p := &raw const x; a := p + p; b := p < p; c := p - p; d := 1 + p; }",
        &[
            "cannot apply `+` to `*const i32` and `*const i32`",
            "cannot apply `<` to `*const i32` and `*const i32`",
            "subtracting two pointers is not supported",
            "write the pointer first: `p + n`",
        ],
    );
}

#[test]
fn values_behind_pointers_are_not_borrowed() {
    check_err(
        "void fn main() { s := own String::from(\"hi\"); p := &raw const s; unsafe { t := own *p; } }",
        &["a `String` behind a pointer cannot be borrowed or given away", "own (*p).copy()"],
    );
    // Inside `unsafe` it can be borrowed: the borrow counts as one of the pointer `p`
    // (or of the parameter it comes from, which a method may return: see `MutexGuard`).
    assert_eq!(run_ok("void fn main() { s := own String::from(\"hi\"); p := &raw const s; unsafe { t := *p; println(\"{0}\", t); } }"), "hi\n");
    check_err(
        "struct B { String s; } B fn get(*const B p) { unsafe { return *p; } } void fn main() { }",
        &["cannot return a borrow of local variable `p`"],
    );
    assert_eq!(
        run_ok(
            "struct In { String s; } struct W { *const In p; } \
             impl W { String fn text(this) { unsafe { return (*this.p).s; } } } \
             void fn main() { i := own In { s = own String::from(\"in\") }; w := own W { p = &i }; println(\"{0}\", w.text()); }"
        ),
        "in\n"
    );
    let out = run_ok("void fn main() { s := own String::from(\"hi\"); p := &raw const s; unsafe { println(\"{0}\", *p); t := own (*p).copy(); println(\"{0}\", t + \"!\"); } }");
    assert_eq!(out, "hi\nhi!\n");
}

// ----- addresses and casts -------------------------------------------------------------

#[test]
fn integer_address_casts() {
    let out = run_ok(
        r#"
const *const u32 STATUS = (*const u32)0x40021000;
void fn main() {
    mut *mut u32 reg = (*mut u32)0x40021000;
    reg = reg + 2;
    println("{0}", reg == (*const u32)0x40021008);
    println("{0}", STATUS == (*const u32)0x40021000);
}
"#,
    );
    assert_eq!(out, "true\ntrue\n");
    check_ok("void fn main() { x := 1; p := &raw const x; i32 n = (i32)p; *const f64 q = (*const f64)p; }");
}

// ----- runtime errors (the interpreter has no real memory) -----------------------------

#[test]
fn fixed_address_cannot_be_used_in_the_interpreter() {
    run_err(
        "void fn main() { *mut u32 reg = (*mut u32)0x40021000; unsafe { *reg = 1; } }",
        &["cannot use the fixed address 0x40021000 in the interpreter"],
    );
}

#[test]
fn dangling_pointer_is_a_runtime_error() {
    run_err(
        "*const i32 fn bad() { x := 5; return &x; }\nvoid fn main() { p := bad(); unsafe { println(\"{0}\", *p); } }",
        &["the pointer points to `x`, which no longer exists"],
    );
    run_err(
        r#"
void fn main() {
    i32 zero = 0;
    mut *const i32 p = &zero;
    foreach (i in 0..1) {
        y := i;
        if (i == 0) { p = &y; } else { unsafe { println("{0}", *p); } }
    }
}
"#,
        &["the pointer points to `y`, which no longer exists"],
    );
}

#[test]
fn leaving_the_array_is_a_runtime_error() {
    run_err(
        "void fn main() { i32[3] a = [1, 2, 3]; p := &raw const a[1]; unsafe { println(\"{0}\", *(p + 2)); } }",
        &["the pointer is outside of the array `a`: element 3, but it has 3 elements"],
    );
    run_err(
        "void fn main() { x := 1; p := &raw const x; unsafe { println(\"{0}\", *(p + 1)); } }",
        &["the pointer was moved 1 element away from `x`, which is not an array element"],
    );
}

// ----- syntax --------------------------------------------------------------------

#[test]
fn pointer_without_value_needs_one() {
    check_err("void fn main() { *const i32 p; *mut i32 q; r := p; s := q; }", &["`p` is used before it gets a value", "`q` is used before it gets a value"]);
}

#[test]
fn multiplication_still_works() {
    let out = run_ok("void fn main() { a := 6; b := 7; c := a * b; println(\"{0}\", c); println(\"{0}\", a*b); }");
    assert_eq!(out, "42\n42\n");
}

// ----- the prefix syntax read left to right -------------------------------------------

#[test]
fn arrays_of_pointers_and_pointers_to_arrays() {
    let out = run_ok(
        r#"
void fn main() {
    mut a := 1;
    mut b := 2;
    (*mut i32)[2] ptrs = [&mut a, &mut b];
    unsafe {
        *ptrs[0] = 10;
        *ptrs[1] += 5;
    }
    println("{0}", a);
    println("{0}", b);
    i32[3] nums = [4, 5, 6];
    *const i32[3] whole = &nums;
    unsafe { println("{0}", (*whole)[2]); }
}
"#,
    );
    assert_eq!(out, "10\n7\n6\n");
    check_err(
        "void fn main() { x := 1; (*const i32)[1] ps = [&x]; i32 n = ps; }",
        &["(*const i32)[1]"],
    );
}

#[test]
fn inferred_pointer_types_read_left_to_right() {
    check_err(
        "void fn main() { mut x := 1; p := &raw const x; mut q := &raw mut x; i32 a = p; i32 b = q; pp := &raw const q; i32 c = pp; }",
        &["found `*const i32`", "found `*mut i32`", "found `*const *mut i32`"],
    );
}

#[test]
fn mut_star_parameter_must_not_get_a_local_address() {
    check_err(
        "void fn bad(&mut *mut i32 out) { mut x := 5; *out = &mut x; }\nvoid fn main() { }",
        &["`out` gives the caller the address of `x`, which no longer exists when the function returns"],
    );
    check_err(
        "void fn f(&mut *mut i32 out) { }\nvoid fn main() { mut a := 1; *mut i32 c = &mut a; f(&mut c); }",
        &["because `c` is not `mut`", "`mut *mut i32 c = ...;`"],
    );
    // The old meaning of `mut` in front: the caller marks what it lends.
    check_err(
        "void fn f(mut *mut i32 out) { }\nvoid fn main() { mut a := 1; mut *mut i32 c = &mut a; f(mut c); }",
        &["`f` does not change this argument", "`&mut *mut i32`"],
    );
}

#[test]
fn repointing_a_variable_without_mut_is_explained() {
    check_err(
        "void fn main() { x := 1; *const i32 p = &x; p = &x; }",
        &["cannot assign to `p` because it is not `mut`", "`mut *const i32 p = ...;`"],
    );
}

#[test]
fn a_field_follows_the_variable_that_holds_it() {
    let out = run_ok(
        r#"
struct S { *const i32 p; }
void fn main() {
    a := 1;
    b := 2;
    mut s := own S { p = &a };
    s.p = &b;
    unsafe { println("{0}", *s.p); }
    mut (*const i32)[2] ps = [&a, &a];
    ps[1] = &b;
    unsafe { println("{0}", *ps[1]); }
}
"#,
    );
    assert_eq!(out, "2\n2\n");
    check_err(
        "struct S { *const i32 p; }\nvoid fn main() { a := 1; s := own S { p = &a }; s.p = &a; }",
        &["because `s` is not `mut`"],
    );
}

// ----- casts between pointers and to numbers ---------------------------------------

#[test]
fn pointer_casts_check_rights() {
    check_err(
        "void fn main() { x := 1; p := &raw const x; q := (*mut i32)p; }",
        &["casting `*const i32` to `*mut i32` makes read-only data writable, so it is allowed only inside `unsafe { ... }`"],
    );
    check_err(
        "void fn main() { x := 1; p := &raw const x; pp := &raw const p; q := (*const *mut i32)pp; }",
        &["makes read-only data writable"],
    );
    check_err(
        "void fn main() { x := 1; p := &raw const x; f64 a = (f64)p; bool b = (bool)p; }",
        &["a pointer can be cast only to an integer type (its address) or to another pointer type"],
    );
    // Safe: another type, fewer rights, the address.
    check_ok("void fn main() { mut x := 1; p := &raw mut x; b := (*const u8)p; c := (*const i32)p; usize a = (usize)p; u8 s = (u8)p; }");
    // Adding `mut` in `unsafe` needs data inside a type with `InnerMut`.
    check_err(
        "void fn main() { x := 1; p := &raw const x; unsafe { q := (*mut i32)p; } }",
        &["makes read-only data writable, but it is not inside a type with `InnerMut`"],
    );
    check_err(
        "struct S { i32 n; } void fn bump(S s) { unsafe { p := (*mut i32)&s.n; *p = 2; } } void fn main() { }",
        &["not inside a type with `InnerMut`"],
    );
    check_ok(
        "struct Cell { i32 n; } impl InnerMut for Cell { } \
         void fn bump(Cell c) { unsafe { p := (*mut i32)&c.n; *p = *p + 1; } } \
         void fn main() { c := own Cell { n = 1 }; bump(c); println(\"{0}\", c.n); }",
    );
}

#[test]
fn inner_mut_rules() {
    // A user type with `InnerMut` changes through a read-only `this`, like the std ones.
    let out = run_ok(
        r#"
struct Counter { i32 n; }
impl InnerMut for Counter { }
unsafe impl Sync for Counter { }
impl Counter {
    void fn bump(this) { unsafe { p := (*mut i32)&this.n; *p = *p + 1; } }
}
struct Holder { Counter c; }
static Counter TOTAL = Counter { n = 0 };
void fn main() {
    TOTAL.bump();
    TOTAL.bump();
    println("{0}", TOTAL.n);
    h := own Holder { c = Counter { n = 5 } };
    unsafe { p := (*mut i32)&h.c.n; *p = 9; }
    println("{0}", h.c.n);
}
"#,
    );
    assert_eq!(out, "2\n9\n");
    check_err("copy struct C { i32 n; } impl InnerMut for C { } void fn main() { }", &["`C` is a copy type, so it cannot have `InnerMut`"]);
    check_err(
        "struct C { i32 n; } impl InnerMut for C { } struct H { C c; } const H X = H { c = C { n = 1 } }; void fn main() { }",
        &["`X` cannot be a `const`"],
    );
    check_err("struct C { i32 n; } impl InnerMut for C { } void fn main() { c := own C { n = 1 }; d := own c.copy(); }", &["a `C` cannot be copied"]);
}

#[test]
fn pointer_casts_in_the_interpreter() {
    // Back to the real type works; reading as another type needs real memory.
    let out = run_ok(
        r#"
void fn main() {
    mut x := 5;
    p := &raw mut x;
    v := (*mut void)p;
    q := (*mut i32)v;
    unsafe { *q = 6; }
    println("{0}", x);
    r := (*mut u32)0x1000;
    println("{0}", (usize)(r + 1));
    println("{0}", (*const u8)r == (*const u8)0x1000);
}
"#,
    );
    assert_eq!(out, "6\n4100\ntrue\n");
    run_err(
        "void fn main() { x := 5; b := (*const u8)&x; unsafe { println(\"{0}\", *b); } }",
        &["the pointer to `x` was cast to point to `u8`, but `x` holds `i32`"],
    );
    run_err(
        "void fn main() { x := 5; p := &raw const x; println(\"{0}\", (usize)p); }",
        &["the interpreter has no real address of `x`"],
    );
}

fn check_ok(src: &str) {
    let (ok, _, err) = flint("check", src);
    assert!(ok, "program was rejected:\n{err}");
}

/// `&x` / `&mut x` must respect active borrows, like in Rust.
#[test]
fn address_of_a_lent_variable() {
    let p = "struct P { i32 x; i32 y; }\nvoid fn two(mut P a, *const i32 b) { a.x = 1; }\n";
    let main = |body: &str| format!("{p}void fn main() {{ mut a := own P {{ x = 1, y = 2 }}; mut n := [1, 2, 3]; {body} }}");
    let changing = "because it is lent for changing";
    let reading = "because it is borrowed";
    for (body, msg) in [
        ("m := mut a; *mut P p = &mut a; m.x = 5;", changing),
        ("m := mut a; p := &raw const a; m.x = 5;", changing),
        ("m := mut a; p := &raw const a.y; m.x = 5;", changing),
        ("m := mut a; p := &raw mut a.y; m.x = 5;", changing),
        ("r := a; p := &raw mut a; println(\"{0}\", r.x);", reading),
        ("r := a; p := &raw mut a.y; println(\"{0}\", r.x);", reading),
        ("m := mut n; p := &raw const n[1]; m[0] = 5;", changing),
        ("s := n[0..1]; p := &raw mut n[2]; println(\"{0}\", s[0]);", reading),
        ("two(mut a, &a.y);", changing),
        ("m := mut a; while (m.x < 5) { p := &raw const a; m.x = m.x + 1; }", changing),
    ] {
        check_err(&main(body), &["cannot take", "address of", msg]);
    }
    for body in [
        // The borrow is not used any more.
        "m := mut a; m.x = 5; p := &raw mut a; q := &raw const a;",
        "r := a; println(\"{0}\", r.x); p := &raw mut a;",
        // Two readers.
        "r := a; p := &raw const a; println(\"{0}\", r.x);",
        // Through the borrow itself.
        "m := mut a; p := &raw mut m.x; m.y = 5;",
        // The pointer itself is not tracked.
        "p := &raw mut a; m := mut a; m.x = 5; unsafe { (*p).x = 6; }",
        "p := &raw mut a; q := &raw mut a; r := &raw const a;",
    ] {
        check_ok(&main(body));
    }
}
