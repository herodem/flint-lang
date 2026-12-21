//! Tests of ranges as values: `Range`, `RangeInclusive`, `RangeFrom`, `RangeTo`, `RangeToInclusive`, `RangeFull`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_range_test_{}_{n}.fl", std::process::id()));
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

#[test]
fn ranges_are_values() {
    let out = run_both(
        r#"
struct Span { Range<usize> r; }
RangeInclusive<i32> fn digits() { return 0..9; }

void fn main() {
    r := 1..3;
    println("{0}", r);
    println("{0}", 0..<3);
    println("{0}", 2..);
    println("{0}", ..<4);
    println("{0}", ..4);
    println("{0}", ..);
    mut n := 0;
    foreach (i in digits()) { n += i; }
    println("{0}", n);
    sp := own Span { r = 2..<4 };
    println("{0}", sp.r.start);
    println("{0}", (1..5).contains(5));
    println("{0}", (1..<5).contains(5));
    e := 3..<3;
    println("{0}", e.isEmpty());
    println("{0}", r == (1..3));
}
"#,
    );
    assert_eq!(out, "1..3\n0..<3\n2..\n..<4\n..4\n..\n45\n2\ntrue\nfalse\ntrue\ntrue\n");
}

#[test]
fn ranges_give_new_iterators() {
    let out = run_both(
        r#"
void fn main() {
    r := 0..<3;
    foreach (i in r) { println("{0}", i); }
    foreach (i in r) { println("{0}", i); }
    mut it := own r.iter();
    println("{0}", it.next());
    foreach (i in mut it) { println("{0}", i); }
    mut usize n = 0;
    foreach (b in RangeInclusive<u8> { start = 250, end = 255 }) { n += 1; }
    println("{0}", n);
    foreach (c in 5..) {
        if (c > 6) { break; }
        println("{0}", c);
    }
}
"#,
    );
    assert_eq!(out, "0\n1\n2\n0\n1\n2\nSome(0)\n1\n2\n6\n5\n6\n");
}

#[test]
fn a_range_is_no_iterator() {
    check_err("void fn main() {\n    r := 0..<3;\n    r.next();\n}\n", &["no method `next`"]);
}

#[test]
fn text_and_arrays_with_ranges() {
    let out = run_both(
        r#"
void fn main() {
    s := "Ahoj světe";
    println("{0}", s[0..3]);
    println("{0}", s[5..]);
    println("{0}", s[..<4]);
    println("{0}", s[..]);
    Range<usize> part = 2..<4;
    println("{0}", s[part]);
    println("{0}", s.get(5..));
    println("{0}", s.get(0..<40));
    i32[5] a = [1, 2, 3, 4, 5];
    println("{0}", a[2..]);
    println("{0}", a[..<2]);
    println("{0}", a[..1]);
    println("{0}", a[..]);
}
"#,
    );
    assert_eq!(out, "Ahoj\nsvěte\nAhoj\nAhoj světe\noj\nSome(světe)\nNone\n[3, 4, 5]\n[1, 2]\n[1, 2]\n[1, 2, 3, 4, 5]\n");
}

#[test]
fn own_types_take_ranges() {
    let out = run_both(
        r#"
struct Row { i32[5] cells; }

impl Index<RangeInclusive<usize>> for Row {
    type Output = usize;
    usize fn index(this, RangeInclusive<usize> r) { return r.end - r.start + 1; }
}

usize fn width<R>(R r) where R : Copy { return 0; }

void fn main() {
    row := own Row { cells = [1, 2, 3, 4, 5] };
    println("{0}", row[1..3]);
    println("{0}", width(1..<2));
}
"#,
    );
    assert_eq!(out, "3\n0\n");
}

#[test]
fn range_literals_take_their_type_from_use() {
    let out = run_both(
        r#"void fn main() {
    s := "abcdef";
    r := 1..3;
    println("{0}", s[r]);
    t := 2..;
    println("{0}", s[t]);
    u := ..<2;
    println("{0}", s[u]);
    v := 2..<4;
    println("{0}", s[v]);
    d := 1..<3;
    i32 x = d.start;
    println("{0}", x);
    mut n := 0;
    foreach (i in d) { n += i; }
    println("{0}", n);
}
"#,
    );
    assert_eq!(out, "bcd\ncdef\nab\ncd\n1\n3\n");
}

#[test]
fn char_ranges_skip_surrogates() {
    let out = run_both(
        r#"void fn main() {
    foreach (c in 'a'..'e') { println("{0}", c); }
    r := 'x'..<'z';
    foreach (c in r) { println("{0}", c); }
    println("{0}", r.contains('y'));
    a := '\u{D7FE}';
    b := '\u{E001}';
    foreach (c in a..b) { println("{0}", (u32)c); }
    println("{0}", '\u{10FFFF}'.forward().isNone());
    println("{0}", '\0'.backward().isNone());
    println("{0}", '\u{E000}'.backward().unwrap() == '\u{D7FF}');
    foreach (c in 'x'..<'x') { println("{0}", c); }
}
"#,
    );
    assert_eq!(out, "a\nb\nc\nd\ne\nx\ny\ntrue\n55294\n55295\n57344\n57345\ntrue\ntrue\ntrue\n");
}

#[test]
fn methods_on_temporary_values() {
    let out = run_both(
        r#"struct Pair<T> { T a; T b; }
impl<T> Pair<T> where T : Copy, Comparable { T fn max(this) { return this.a < this.b ? this.b : this.a; } }
void fn main() {
    println("{0}", Pair { a = 3, b = 9 }.max());
    println("{0}", Pair { a = 2.5, b = 1.0 }.max());
    println("{0}", (1..).contains(3));
    println("{0}", (..<4).contains(4));
    println("{0}", ('a'..'z').contains('q'));
    println("{0}", (3..<3).isEmpty());
}
"#,
    );
    assert_eq!(out, "9\n2.5\ntrue\nfalse\ntrue\ntrue\n");
}

#[test]
fn number_bits_read_as_another_type() {
    let out = run_both(
        r#"void fn main() {
    u32 n = 0x1F600;
    i32 m = -1;
    f32 f = 1.0;
    unsafe {
        println("{0}", *(* const char)&n);
        println("{0}", *(* const u32)&m);
        println("{0}", *(* const u32)&f);
    }
}
"#,
    );
    assert_eq!(out, "😀\n4294967295\n1065353216\n");
    // A compiled program does not check it (like Rust, such a `char` is undefined behavior);
    // the interpreter stops.
    let (ok, _, err) = flint(
        "run --interp",
        r#"void fn main() {
    u32 n = 0xD800;
    unsafe { println("{0}", *(* const char)&n); }
}
"#,
    );
    assert!(!ok && err.contains("not a valid `char`"), "{err}");
}
