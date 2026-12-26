//! Tests of `&raw const x`, `&raw mut x`, `#[packed]` structs and unaligned access.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_packed_test_{}_{n}.fl", std::process::id()));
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

fn run_ok(cmd: &str, src: &str) -> String {
    let (ok, out, err) = flint(cmd, src);
    assert!(ok, "program failed:\n{err}");
    out
}

const PROGRAM: &str = r##"
use std::heap::String;
#[packed]
struct Header { u8 kind; u32 size; f64 ratio; string text; u16[3] arr; Inner inner; (u8, u32) pair; Option<i32> opt; }
copy struct Inner { u8 a; u64 b; }
#[packed] struct Named { u8 a; String name; u8 b; }
#[packed] copy struct Two { u8 a; u32 b; }
#[packed] struct Gen<T> { u8 a; T v; }
static mut u32 counter = 7;
static Two TW = Two { a = 1, b = 77 };
u64 fn sum(Inner i) { return (u64)i.a + i.b; }
void fn main() {
    mut h := own Header { kind = 1, size = 70000, ratio = 2.5, text = "ahoj", arr = [1, 2, 3], inner = Inner { a = 4, b = 5 }, pair = (6, 7), opt = Some(8) };
    h.size += 1;
    h.arr[1] = 20;
    h.inner.b = 50;
    h.pair.1++;
    println("{0} {1} {2} {3} {4}", h.kind, h.size, h.ratio, h.text, h.arr[1]);
    println("{0} {1} {2}", sum(h.inner), h.pair.1, h.text.len());
    println("{0}", h.opt.unwrap());
    p := &raw const h.size;
    q := &raw mut h.inner.b;
    unsafe {
        println("{0}", p.readUnaligned());
        q.writeUnaligned(99);
    }
    println("{0}", h.inner.b);
    k := &raw const h.kind;
    unsafe { println("{0}", *k); }
    mut n := own Named { a = 1, name = own String::from("Jan"), b = 2 };
    n.name = own String::from("Petr");
    s := own n.name;
    println("{0} {1}", s, n.b);
    g := own Gen<i64> { a = 1, v = 12 };
    println("{0}", g.v);
    c := &raw mut counter;
    unsafe { *c = 9; println("{0}", counter); }
    r := &raw const *c;
    unsafe { println("{0}", *r); }
    println("{0}", TW.b);
    raw := 5;
    z := &raw const raw;
    unsafe { println("{0}", *z); }
    x := h.arr;
    println("{0}", x[2]);
}
"##;

const EXPECTED: &str = "1 70001 2.5 ahoj 20\n54 8 4\n8\n70001\n99\n1\nPetr 2\n12\n9\n9\n77\n5\n3\n";

#[test]
fn packed_fields_native() {
    assert_eq!(run_ok("run", PROGRAM), EXPECTED);
}

#[test]
fn packed_fields_interpreter() {
    assert_eq!(run_ok("run --interp", PROGRAM), EXPECTED);
}

/// No unused bytes: 1 + 4 bytes, the plain struct has 8.
#[test]
fn packed_size() {
    let out = run_ok("run", r##"
#[packed] copy struct Two { u8 a; u32 b; }
copy struct Plain { u8 a; u32 b; }
void fn main() {
    a := [Two { a = 1, b = 2 }, Two { a = 3, b = 4 }];
    b := [Plain { a = 1, b = 2 }, Plain { a = 3, b = 4 }];
    println("{0} {1} {2}", (usize)&raw const a[1] - (usize)&raw const a[0], (usize)&raw const b[1] - (usize)&raw const b[0], (usize)&raw const a[0].b - (usize)&raw const a[0]);
}
"##);
    assert_eq!(out, "5 8 1\n");
}

/// Any address, also in the middle of a buffer of bytes.
#[test]
fn unaligned_access_in_a_buffer() {
    let out = run_ok("run", "void fn main() {\n mut u8[8] b = [0; 8];\n p := (*mut u32)&mut b[1];\n unsafe { p.writeUnaligned(0x01020304); println(\"{0} {1}\", p.readUnaligned(), b); }\n}\n");
    assert_eq!(out, "16909060 [0, 4, 3, 2, 1, 0, 0, 0]\n");
}

const DECLS: &str = r##"use std::heap::{String, List};
struct In { i32 a; u8 b; }
impl In { i32 fn get(this) { return this.a; } void fn inc(mut this) { this.a += 1; } }
copy struct Ci { i32 a; }
impl Ci { i32 fn get(this) { return this.a; } }
struct V { i32 a; }
impl AddAssign<i32> for V { void fn addAssign(mut this, i32 o) { this.a += o; } }
#[packed] struct H { u8 k; u32 size; In inner; i32[4] arr; u8[4] bytes; Option<String> opt; String name; List<i32> list; Ci ci; V v; }
void fn take(In i) {} void fn add(mut u32 x) { x += 1; } void fn sl(i32[] s) {} void fn bs(mut u8[] s) { s[0] = 9; }
H fn dummy(H h) { return h; }
static mut u32 C = 1;
void fn main() {}
"##;

/// One function per body, so everything is checked in one run.
fn check_bodies(bodies: &[&str]) -> (bool, String) {
    let mut src = DECLS.to_string();
    for (i, b) in bodies.iter().enumerate() {
        src += &format!("void fn f{i}() {{\n{LOCAL}\n{b}\n}}\n");
    }
    let (ok, _, err) = flint("check", &src);
    (ok, err)
}

const LOCAL: &str = r##" mut h := own H { k = 1, size = 2, inner = In { a = 1, b = 2 }, arr = [1,2,3,4], bytes = [1,2,3,4], opt = Some(own String::from("x")), name = own String::from("n"), list = own List<i32>::new(), ci = Ci { a = 3 }, v = V { a = 1 } };
"##;

#[test]
fn borrows_of_unaligned_fields_are_errors() {
    let lies = "it lies in the packed struct `H`";
    let bodies = [
        "p := &h.size;",
        "p := &mut h.size;",
        "p := &h.arr[1];",
        "r := h.inner;",
        "r := mut h.inner;",
        "take(h.inner);",
        "add(mut h.size);",
        "x := h.inner.get();",
        "h.inner.inc();",
        "sl(h.arr);",
        "s := h.arr[0..1];",
        "foreach (mut x in h.arr) { x = 1; }",
        "match (h.opt) { Some(s) => { println(\"{0}\", s); } None => {} }",
        "n := h.name.len();",
        "n := h.list[0];",
        "p := &raw mut h; unsafe { q := &(*p).size; }",
        "p := &raw mut h; unsafe { (*p).inner.inc(); }",
        "p := &raw mut h; unsafe { x := (*p).inner.get(); }",
        "p := &raw mut h; unsafe { take((*p).inner); }",
    ];
    let (ok, err) = check_bodies(&bodies);
    assert!(!ok);
    // The label at the place in the source may repeat the text of the title.
    let titles = err.lines().filter(|l| l.starts_with("Error:") && l.contains(lies)).count();
    assert_eq!(titles, bodies.len(), "{err}");
    assert!(err.contains(&format!("{} error(s) found", bodies.len())), "{err}");
    // Operator methods are checked once the rest is right.
    let (ok, err) = check_bodies(&["h.v += 1;"]);
    assert!(!ok && err.contains(lies), "{err}");
}

#[test]
fn raw_addresses() {
    let (ok, err) = check_bodies(&[
        "p := &raw mut C; q := &raw const C;",
        "p := &raw const h; q := &raw const *p;",
        "p := &h.k; m := mut h.bytes; m[0] = 3;",
        "p := &raw const h.arr[1];",
        "p := &raw const h; unsafe { q := &raw const (*p).size; }",
    ]);
    assert!(ok, "{err}");
    let cases = [
        ("p := &raw const C; x := *p;", "only allowed inside `unsafe"),
        ("p := &raw const h; q := &raw const (*p).size;", "only allowed inside `unsafe"),
        ("m := mut h; q := &raw const h.size; m.k = 1;", "because it is lent for changing"),
        ("m := h; q := &raw mut h.size; println(\"{0}\", m.k);", "because it is borrowed"),
        ("c := 1; q := &raw mut c;", "because `c` is not `mut`"),
        ("p := &raw const h.size; x := p.readUnaligned();", "only allowed inside `unsafe"),
        ("p := &raw const h.size; unsafe { p.writeUnaligned(1); }", "`writeUnaligned` needs a pointer through which data may be written"),
        ("p := &C;", "cannot take `&C`: `C` is a `static mut`"),
        ("unsafe { p := &mut C; }", "write `&raw mut C`"),
        ("p := &raw const h.name; unsafe { q := p.readUnaligned(); }", "must be marked `own`"),
        ("s := own String::from(\"a\"); p := &raw mut h.name; unsafe { p.writeUnaligned(s); }", "would give it away"),
    ];
    let (ok, err) = check_bodies(&cases.map(|c| c.0));
    assert!(!ok);
    assert!(err.contains(&format!("{} error(s) found", cases.len())), "{err}");
    for (body, msg) in cases {
        assert!(err.contains(msg), "{body}: expected `{msg}` in:\n{err}");
    }
}

#[test]
fn packed_attribute_errors() {
    for (src, msg) in [
        ("#[packed]\nvoid fn main() {}\n", "`#[packed]` is written before a struct"),
        ("#[unsafe(packed)]\nstruct A { u8 a; }\nvoid fn main() {}\n", "`packed` is not unsafe"),
        ("#[packed(\"1\")]\nstruct A { u8 a; }\nvoid fn main() {}\n", "`packed` takes no value"),
        ("#[packed]\n#[packed]\nstruct A { u8 a; }\nvoid fn main() {}\n", "`packed` is written twice"),
    ] {
        let (ok, _, err) = flint("check", src);
        assert!(!ok && err.contains(msg), "expected `{msg}` in:\n{err}");
    }
}

/// Values that are not copied: a bitwise copy, nothing is cleaned up twice or forgotten.
#[test]
fn unaligned_access_of_owned_values() {
    let src = r##"
use std::heap::String;
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.id); } }
#[packed] struct P { u8 a; D d; String s; }
struct S { i32 x; i32[2] a; }
static mut i32 N = 0;
static mut S ST = S { x = 1, a = [1, 2] };
void fn main() {
    mut p := own P { a = 1, d = D { id = 1 }, s = own String::from("jedna") };
    q := &raw mut p.d;
    s := &raw mut p.s;
    unsafe {
        old := own q.readUnaligned();
        q.writeUnaligned(own D { id = 2 });
        println("old {0}", old.id);
        t := own s.readUnaligned();
        n := own String::from("dva");
        s.writeUnaligned(own n);
        println("{0}", t);
        N = 5; N += 1; ST.x = 7; ST.a[1] = 9;
        r := &raw mut ST.a[1];
        *r += 1;
        println("{0} {1} {2}", N, ST.x, ST.a[1]);
    }
    z := own p.s;
    println("{0}", z);
}
"##;
    for cmd in ["run", "run --interp"] {
        assert_eq!(run_ok(cmd, src), "old 1\njedna\n6 7 10\ndrop 1\ndva\ndrop 2\n");
    }
}

/// `&` of a `static mut` is an error everywhere, like in Rust 2024; `&raw` is not.
#[test]
fn address_of_static_mut_needs_raw() {
    let decls = "struct S { i32 x; }\nstatic mut S ST = S { x = 1 };\nstatic mut u8[4] BUF = [0; 4];\n";
    for (body, help) in [
        ("p := &ST;", "write `&raw const ST`"),
        ("p := &mut ST;", "write `&raw mut ST`"),
        ("p := &ST.x;", "write `&raw const ST.x`"),
        ("p := &mut BUF[1];", "write `&raw mut BUF[1]`"),
    ] {
        for src in [format!("{decls}void fn main() {{ {body} }}\n"), format!("{decls}void fn main() {{ unsafe {{ {body} }} }}\n")] {
            let (ok, _, err) = flint("check", &src);
            assert!(!ok && err.contains("is a `static mut`") && err.contains(help) && err.contains("1 error(s) found"), "{body}:\n{err}");
        }
    }
    let (ok, _, err) = flint("check", &format!("{decls}void fn main() {{ p := &raw mut ST.x; q := &raw const BUF[1]; unsafe {{ ST.x = 5; ST.x += 1; BUF[1] = 2; *p = 3; }} }}\n"));
    assert!(ok, "{err}");
}
