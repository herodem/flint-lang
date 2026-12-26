//! `union`, the marker trait `NoDrop`, and what std::mem builds from them in plain
//! Flint: `ManuallyDrop`, `MaybeUninit`, `mem::forget` (and `std::heapless::List`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_unions_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(&path);
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

fn has_clang() -> bool {
    Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok()
}

fn run_native(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "native program failed:\n{err}\n{out}");
    assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
    out
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_both(src: &str) -> String {
    let (ok, out, err) = flint("run --interp", src);
    assert!(ok, "program failed:\n{err}\n{out}");
    if has_clang() {
        assert_eq!(run_native(src), out, "native output differs");
    }
    out
}

/// The first error of the program.
fn error(src: &str) -> String {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "no error in:\n{src}");
    err
}

/// Types used by the small programs below.
const TYPES: &str = r#"
use std::mem;
use std::mem::{ManuallyDrop, MaybeUninit};
struct Tok { i32 id; }
impl Drop for Tok { void fn drop(mut this) { println("drop {0}", this.id); } }
union Own { ManuallyDrop<Tok> t; i32 n; }
union Num { i32 a; f32 b; }
"#;

fn both(body: &str) -> String {
    run_both(&format!("{TYPES}{body}"))
}

fn rejected(body: &str, expected: &[&str]) {
    let err = error(&format!("{TYPES}{body}"));
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

#[test]
fn unions_and_manual_clean_up() {
    let out = run_both(
        r#"
use std::mem;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ptr;
struct Tok { i32 id; }
impl Drop for Tok { void fn drop(mut this) { println("drop {0}", this.id); } }
extern "C" copy union Bits { u32 i; f32 f; }
copy struct Pt { i32 x; i32 y; }
copy union Mix { Pt p; u8[12] raw; f64 d; }
struct Holder { ManuallyDrop<Tok> m; Tok t; }
union Own { ManuallyDrop<Tok> t; i32 n; }
void fn main() {
    mut b := Bits { f = 1.0 };
    unsafe { println("{0:X}", b.i); }
    b.f = 2.0;
    unsafe { println("{0:X} {1}", b.i, b.f); b.i += 1; println("{0}", b.f > 2.0); }
    c := b;
    unsafe { println("{0:X}", c.i); }
    mut m := Mix { d = 1.5 };
    m.p = Pt { x = 1, y = 2 };
    m.p.x = 5;
    unsafe { println("{0} {1}", m.p.x, m.p.y); }
    mem::forget(own Tok { id = 1 });
    mut h := own Holder { m = own ManuallyDrop::new(own Tok { id = 2 }), t = Tok { id = 3 } };
    h.m.id = 4;
    println("{0}", h.m.id);
    k := own ManuallyDrop::intoInner(own h.m);
    println("k {0}", k.id);
    mut s := own MaybeUninit<Tok>::uninit();
    s.write(own Tok { id = 10 });
    unsafe { println("{0}", s.assumeInitRef().id); mm := mut s.assumeInitMut(); mm.id = 11; }
    unsafe { v := own s.assumeInit(); println("v {0}", v.id); }
    mut u := own MaybeUninit<Tok>::new(own Tok { id = 20 });
    unsafe { u.assumeInitDrop(); }
    mut o := own Own { n = 3 };
    o.t = own ManuallyDrop::new(own Tok { id = 30 });
    unsafe { x := own o.t; println("x {0}", x.id); }
    mut r := own MaybeUninit<Tok[3]>::uninit();
    unsafe {
        p := (*mut Tok)r.mutPtr();
        ptr::write(p + 1, own Tok { id = 41 });
        println("{0}", (*(p + 1)).id);
        ptr::dropInPlace(p + 1, 1);
    }
}
"#,
    );
    assert_eq!(out, "3F800000\n40000000 2\ntrue\n40000001\n5 2\n4\nk 4\n10\nv 11\ndrop 11\ndrop 20\nx 30\n41\ndrop 41\ndrop 4\ndrop 3\n");
}

#[test]
fn heapless_list_cleans_up_only_its_values() {
    let out = run_both(
        r#"
use std::heapless::{List, String};
struct Tok { i32 id; }
impl Drop for Tok { void fn drop(mut this) { println("drop {0}", this.id); } }
static mut List<i32, 4> G = own List::new();
void fn sum(i32[] a) { mut s := 0; foreach (x in a) { s += x; } println("sum {0}", s); }
void fn main() {
    mut List<Tok, 4> l = own List::new();
    l.push(own Tok { id = 1 }); l.push(own Tok { id = 2 }); l.push(own Tok { id = 3 });
    l.insert(1, own Tok { id = 9 });
    r := own l.remove(0);
    println("r {0} len {1}", r.id, l.len());
    foreach (t in l) { println("{0}", t.id); }
    foreach (mut t in l) { t.id += 100; }
    println("{0}", l[0].id);
    l[0] = own Tok { id = 50 };
    p := own l.pop();
    println("popped {0}", p.unwrap().id);
    l.clear();
    println("cleared");
    l.push(own Tok { id = 60 });
    mut List<i32, 8> n = own List::of([3, 1, 2]);
    n.push(4);
    println("{0} {1}", n, n == List<i32, 8>::of([3, 1, 2, 4]));
    sum(n);
    n[0] = 7; n.swap(0, 1);
    println("{0} {1}", n[1..$], n[$]);
    c := own n.copy();
    println("{0}", c);
    mut List<String<8>, 3> s = own List::new();
    s.push(own String::from("a")); s.push(own String::from("b"));
    s[0].append("x");
    println("{0}", s);
    unsafe { g := &raw mut G; (*g).push(5); println("{0}", (*g).len()); }
}
"#,
    );
    assert_eq!(out, "r 1 len 3\n9\n2\n3\n109\ndrop 109\npopped 103\ndrop 103\ndrop 50\ndrop 102\ncleared\n[3, 1, 2, 4] true\nsum 10\n[7, 2, 4] 4\n[1, 7, 2, 4]\n[ax, b]\n1\ndrop 1\ndrop 60\n");
    let out = run_both(
        r#"
use std::heapless::List;
use std::heap::String;
void fn main() {
    mut List<String, 4> s = own List::new();
    s.push(own String::from("jedna")); s.push(own String::from("dva"));
    x := own s.pop();
    println("{0} {1}", x, s);
    s.insert(0, own String::from("nula"));
    d := own s.copy();
    s.clear();
    println("{0} {1}", s.len(), d);
    mut List<List<String, 2>, 2> n = own List::new();
    mut List<String, 2> i = own List::new();
    i.push(own String::from("in"));
    n.push(own i);
    println("{0}", n);
}
"#,
    );
    assert_eq!(out, "Some(dva) [jedna]\n0 [nula, jedna]\n[[in]]\n");
}

#[test]
fn more_programs() {
    // a union with its own `Drop` and methods
    let out = both(
        "impl Num { i32 fn bits(this) { unsafe { return this.a; } } }\nimpl Drop for Num { void fn drop(mut this) { println(\"end\"); } }\n\
         void fn main() { p := own Num { b = 1.0 }; println(\"{0}\", p.bits()); }",
    );
    assert_eq!(out, "1065353216\nend\n");
    // a struct of the program with `NoDrop`: its fields are never cleaned up
    let out = both(
        "struct K { Tok t; i32 n; }\nimpl NoDrop for K { }\nunion U { K k; i32 n; }\n\
         void fn main() { k := own K { t = Tok { id = 1 }, n = 2 }; u := own U { k = own k }; unsafe { println(\"{0}\", u.k.n); } l := own K { t = Tok { id = 5 }, n = 6 }; }",
    );
    assert_eq!(out, "2\n");
    // a new value of a `ManuallyDrop` does not clean up the old one; `dropInner` does
    let out = both(
        "void fn main() { mut m := own ManuallyDrop::new(own Tok { id = 1 }); m = own ManuallyDrop::new(own Tok { id = 2 }); println(\"{0}\", (*m).id); unsafe { ManuallyDrop::dropInner(mut m); } }",
    );
    assert_eq!(out, "2\ndrop 2\n");
    // constants; `union` stays a usable name
    let out = both(
        "static MaybeUninit<i32> G = own MaybeUninit::new(5);\nconst Num Q = Num { b = 1.0 };\nstruct S { i32 x; }\nimpl S { i32 fn union(this) { return 7; } }\n\
         void fn main() { union := 3; s := own S { x = 1 }; unsafe { println(\"{0} {1} {2} {3}\", G.assumeInitRef(), Q.a, union, s.union()); } }",
    );
    assert_eq!(out, "5 1065353216 3 7\n");
    // unions as data of the program, also in arrays with different fields set
    let out = both(
        "copy union C { u8 b; i64 n; f32 f; }\ncopy struct R { u8 a; C c; u8 z; }\nstatic R[3] TABLE = [R { a = 1, c = C { b = 2 }, z = 3 }, R { a = 4, c = C { n = 5 }, z = 6 }, R { a = 7, c = C { f = 1.5 }, z = 8 }];\n\
         void fn main() { unsafe { println(\"{0} {1} {2} {3} {4} {5} {6}\", TABLE[0].c.b, TABLE[0].z, TABLE[1].a, TABLE[1].c.n, TABLE[1].z, TABLE[2].c.f, TABLE[2].z); } }",
    );
    assert_eq!(out, "2 3 4 5 6 1.5 8\n");
    // a type parameter that is `Copy`; a number parameter that is no length of a field
    let out = both(
        "union A<X> where X : Copy { X t; u8 n; }\nstruct Buf<usize N> { usize used; }\nimpl<usize N> Buf<N> { usize fn room(this) { return N - this.used; } }\n\
         void fn main() { a := own A<i32> { t = 1 }; unsafe { println(\"{0}\", a.t); } b := own Buf<7> { used = 1 }; println(\"{0}\", b.room()); }",
    );
    assert_eq!(out, "1\n6\n");
}

#[test]
fn rules_of_unions() {
    rejected("union A { Tok t; i32 n; }\nvoid fn main() { }", &["field `t` of the union `A` has type `Tok`, which may need cleaning up", "ManuallyDrop<Tok> t;"]);
    rejected("union A<X> { X t; i32 n; }\nvoid fn main() { }", &["may need cleaning up", "where X : Copy"]);
    rejected("union A { }\nvoid fn main() { }", &["the union `A` has no fields"]);
    rejected("copy union A { ManuallyDrop<Tok> t; }\nvoid fn main() { }", &["which is not copy"]);
    rejected("void fn main() { p := own Num { a = 1, b = 2.0 }; }", &["a value of the union `Num` sets exactly one field"]);
    rejected("void fn main() { p := own Num { }; }", &["sets exactly one field"]);
    rejected("void fn main() { p := own Num { a = 1 }; println(\"{0}\", p.a); }", &["reading field `a` of the union `Num` is allowed only inside `unsafe { ... }`"]);
    rejected("void fn main() { mut m := own Own { n = 1 }; m.t.id = 3; }", &["reading field `t` of the union `Own`"]);
    rejected("void fn main() { p := own Num { a = 1 }; q := own p.copy(); }", &["a `Num` cannot be copied"]);
    rejected("void fn main() { mut m := own Own { n = 1 }; unsafe { x := own m.t; println(\"{0}\", m.n); } }", &["`m` was given away"]);
    rejected("void fn main() { mut t := own String::from(\"abc\"); mut m := own MaybeUninit<string>::uninit(); m.write(t); t.append(\"x\"); unsafe { println(\"{0}\", m.assumeInitRef()); } }", &["because it is borrowed"]);
}

#[test]
fn rules_of_no_drop() {
    rejected("impl NoDrop for Tok { }\nvoid fn main() { }", &["`Tok` has both `NoDrop` and `Drop`"]);
    rejected("copy struct C { i32 a; }\nimpl NoDrop for C { }\nvoid fn main() { }", &["only a struct or a union without `copy` can have `NoDrop`"]);
    rejected("enum E { X }\nimpl NoDrop for E { }\nvoid fn main() { }", &["only a struct or a union without `copy` can have `NoDrop`"]);
}

#[test]
fn undefined_and_taking_elements_out_are_gone() {
    rejected("void fn main() { x := undefined; }", &["there is no `undefined`", "MaybeUninit<T>"]);
    rejected("void fn main() { unsafe { i32[2] x = [undefined; 2]; } }", &["there is no `undefined`"]);
    rejected("void fn main() { mut a := own [Tok { id = 1 }]; unsafe { x := own a[0]; } }", &["a single element cannot be taken out of an array", "mem::replace(mut a[0], own ...)"]);
}

/// The interpreter has no real memory, so it stops where a compiled program would read other bytes.
#[test]
fn the_interpreter_finds_places_without_a_value() {
    let (ok, _, err) = flint("run --interp", &format!("{TYPES}void fn main() {{ s := own MaybeUninit<i32>::uninit(); unsafe {{ println(\"{{0}}\", s.assumeInit()); }} }}"));
    assert!(!ok && err.contains("this place has no value yet"), "{err}");
    let (ok, _, err) = flint("run --interp", "union U { u8[4] b; i32 n; }\nvoid fn main() { u := own U { n = 1 }; unsafe { println(\"{0}\", u.b); } }");
    assert!(!ok && err.contains("another field of this union was written last"), "{err}");
}
