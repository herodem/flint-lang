//! What collections are made of, for everybody: `unsafe fn`, `std::alloc`,
//! `mem::forget`, `ptr::copy` / `ptr::dropInPlace`, slices from pointers, `Clone`,
//! `#[trackCaller]` and `#[align(N)]`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_raw_memory_test_{}_{n}.fl", std::process::id()));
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

/// A growing list written in plain Flint, the same way as `List` of std::heap.
const VEC: &str = r#"
use std::alloc;
use std::ptr;
struct Vec<T> { *mut T data; usize n; usize cap; }
impl<T> Vec<T> {
    pub own Vec<T> fn new() { return Vec { data = ptr::nullMut(), n = 0, cap = 0 }; }
    pub void fn push(mut this, own T v) {
        if (this.n == this.cap) {
            nc := this.cap == 0 ? 4 : this.cap * 2;
            unsafe { this.data = this.cap == 0 ? alloc::alloc<T>(nc) : alloc::realloc(this.data, this.cap, nc); }
            this.cap = nc;
        }
        unsafe { ptr::write(this.data + this.n, own v); }
        this.n += 1;
    }
    pub T[] fn all(this) { unsafe { return this.data[0..<this.n]; } }
}
impl<T> Drop for Vec<T> {
    void fn drop(mut this) {
        if (this.cap == 0) { return; }
        unsafe {
            foreach (i in 0..<this.n) { x := own ptr::read(this.data + i); }
            alloc::dealloc(this.data, this.cap);
        }
    }
}
impl<T> Clone for Vec<T> where T : Clone {
    own Vec<T> fn copy(this) {
        mut v := own Vec<T>::new();
        foreach (x in this.all()) { v.push(own x.copy()); }
        return v;
    }
}
"#;

/// The list of the user owns its values: grows, copies them with `Clone` and cleans them up.
#[test]
fn own_list_grows_copies_and_drops() {
    let src = format!("{VEC}{}", r#"
struct W { i32 n; }
impl Drop for W { void fn drop(mut this) { println("drop {0}", this.n); } }
impl Clone for W { own W fn copy(this) { return W { n = this.n + 10 }; } }
struct Node { i32 v; Vec<Node> kids; }
struct Both { W a; (i32, W) t; W[2] arr; Option<W> o; }
own (T, T) fn two<T>(T x) where T : Clone { return (own x.copy(), own x.copy()); }
enum Kind { A(W), B(i32) }
void fn main() {
    mut v := own Vec<W>::new();
    foreach (i in 0..<3) { v.push(own W { n = i }); }
    c := own v.copy();
    println("{0} {1}", c.all()[2].n, c.all().len);
    mut n := own Node { v = 1, kids = own Vec<Node>::new() };
    n.kids.push(own Node { v = 2, kids = own Vec<Node>::new() });
    m := own n.copy();
    println("{0}", m.kids.all()[0].v);
    b := own Both { a = W { n = 100 }, t = (1, W { n = 101 }), arr = [W { n = 102 }, W { n = 103 }], o = Some(W { n = 104 }) };
    b2 := own b.copy();
    println("{0} {1} {2}", b2.a.n, b2.t.1.n, b2.arr[1].n);
    t := two(5);
    s := own two(b.a);
    k := own Kind::A(W { n = 500 });
    k2 := own k.copy();
    println("{0} {1}", t.0, s.1.n);
}
"#);
    let out = run_both(&src);
    assert_eq!(out, "12 3\n2\n110 111 113\n5 110\ndrop 510\ndrop 500\ndrop 110\ndrop 110\ndrop 110\ndrop 111\ndrop 112\ndrop 113\ndrop 114\ndrop 100\ndrop 101\ndrop 102\ndrop 103\ndrop 104\ndrop 10\ndrop 11\ndrop 12\ndrop 0\ndrop 1\ndrop 2\n");
}

/// `unsafe fn`, also in traits; a forgotten value is not cleaned up; `ptr::copy` of places that overlap.
#[test]
fn unsafe_fn_forget_and_ptr_copy() {
    let out = run_both(r#"
use std::mem;
use std::ptr;
struct W { string n; }
impl Drop for W { void fn drop(mut this) { println("drop {0}", this.n); } }
unsafe i32 fn twice(i32 x) { return x * 2; }
struct S { i32 v; }
impl S {
    pub unsafe i32 fn raw(this) { return this.v; }
    pub unsafe own S fn mk(i32 v) { return S { v = v }; }
}
trait Tr { unsafe i32 fn go(this); #[trackCaller] void fn chk(this); }
impl Tr for S { unsafe i32 fn go(this) { return 7; } void fn chk(this) { println("chk"); } }
i32 fn g<T>(T x) where T : Tr { x.chk(); unsafe { return x.go(); } }
void fn main() {
    a := own W { n = "a" };
    mem::forget(own a);
    b := own W { n = "b" };
    unsafe {
        println("{0} {1}", twice(4), S::mk(3).raw());
        mut arr := [1, 2, 3, 4, 5];
        p := &raw mut arr[0];
        ptr::copy(p, p + 1, 4);
        println("{0}", arr);
    }
    println("{0}", g(S { v = 1 }));
}
"#);
    assert_eq!(out, "8 3\n[1, 1, 2, 3, 4]\nchk\n7\ndrop b\n");
}

/// Elements and slices behind a pointer are borrowed like places; `'static` in the header wins.
#[test]
fn borrows_through_pointers() {
    let out = run_both(r#"
struct V<T> { *mut T data; usize n; }
impl<T> V<T> {
    pub T fn at(this, usize i) { unsafe { return *(this.data + i); } }
    pub mut T fn atMut(mut this, usize i) { unsafe { return *(this.data + i); } }
    pub T[] fn all(this) { unsafe { return this.data[0..<this.n]; } }
    pub mut T[] fn allMut(mut this) { unsafe { return this.data[0..<this.n]; } }
}
struct P { i32 x; }
const *const u8 ADR = (*const u8)0x08000000;
&'static u8[] fn rom() { unsafe { return ((*const u8)0x08000000)[0..<1024]; } }
&'static u8[] fn view(*const u8 p, usize n) { unsafe { q := p + 1; s := q[0..<n]; return s; } }
&'static P fn one(*const P p) { unsafe { return &*(p + 1); } }
i32 fn sum(i32[] a) { mut s := 0; foreach (x in a) { s += x; } return s; }
void fn main() {
    mut a := own [P { x = 1 }, P { x = 2 }, P { x = 3 }];
    mut v := own V<P> { data = &mut a[0], n = 3 };
    println("{0}", v.at(1).x);
    m := mut v.atMut(2);
    m.x = 9;
    println("{0}", v.all().len);
    foreach (p in v.all()) { println("{0}", p.x); }
    mm := mut v.allMut();
    mm[0].x = 5;
    println("{0}", v.all()[0].x);
    mut nums := [1, 2, 3, 4];
    p := &raw mut nums[0];
    unsafe {
        println("{0}", sum(p[1..2]));
        w := mut p[2..<4];
        w[0] = 30;
        println("{0} {1}", p[0..<4], (p + 1)[0..<2]);
    }
    b := [b'a', b'b', b'c'];
    println("{0}", view(&b[0], 2));
    println("{0}", one(&a[0]).x);
}
"#);
    assert_eq!(out, "2\n3\n1\n2\n9\n5\n5\n[1, 2, 30, 4] [2, 30]\n[98, 99]\n2\n");
}

/// `#[align(N)]` holds in variables, arrays, fields, enums, statics and on the heap.
#[test]
fn aligned_types() {
    if !has_clang() {
        return;
    }
    let out = run_native(r#"
use std::alloc;
use std::ptr;
#[align(64)] struct Line { u8 a; }
#[align(32)] enum En { A(i32), B(u8) }
struct Hold { u8 x; Line l; Option<Line> o; En e; }
#[align(16)] struct G<T> { T v; }
static Line GL = Line { a = 3 };
void fn chk(usize a, usize n, string w) { println("{0} {1}", w, a % n); }
void fn main() {
    u8 z = 1;
    l := own Line { a = 1 };
    arr := own [Line { a = 1 }, Line { a = 2 }];
    h := own Hold { x = 1, l = Line { a = 7 }, o = Some(Line { a = 9 }), e = En::A(5) };
    g := own G<u8> { v = 3 };
    chk((usize)&raw const l, 64, "l"); chk((usize)&raw const arr[1], 64, "arr1"); chk((usize)&raw const arr[1] - (usize)&raw const arr[0], 128, "stride");
    chk((usize)&raw const h.l, 64, "h.l"); chk((usize)&raw const h.e, 32, "h.e"); chk((usize)&raw const g, 16, "g"); chk((usize)&raw const GL, 64, "GL");
    match (h.o) { Some(x) => { chk((usize)&raw const x, 64, "opt"); println("{0}", x.a); } None => {} }
    unsafe {
        foreach (i in 0..<5) {
            mut p := alloc::alloc<Line>(3);
            chk((usize)p, 64, "heap");
            ptr::write(p + 2, own Line { a = 77 });
            p = alloc::realloc(p, 3, 30);
            chk((usize)p, 64, "re"); println("{0}", (*(p + 2)).a);
            alloc::dealloc(p, 30);
        }
    }
    println("{0}", GL.a);
}
"#);
    assert_eq!(out, "l 0\narr1 0\nstride 64\nh.l 0\nh.e 0\ng 0\nGL 0\nopt 0\n9\nheap 0\nre 0\n77\nheap 0\nre 0\n77\nheap 0\nre 0\n77\nheap 0\nre 0\n77\nheap 0\nre 0\n77\n3\n");
}

/// The value on the heap is cleaned up where it lies; memory that nobody gives back is reported.
#[test]
fn drop_in_place_and_leaks() {
    let src = r#"
use std::alloc;
use std::ptr;
struct W { i32 n; }
impl Drop for W { void fn drop(mut this) { println("drop {0}", this.n); } }
void fn main() {
    unsafe {
        p := alloc::alloc<W>(2);
        ptr::write(p, own W { n = 1 });
        ptr::write(p + 1, own W { n = 2 });
        ptr::dropInPlace(p, 2);
        LAST
    }
}
"#;
    assert_eq!(run_both(&src.replace("LAST", "alloc::dealloc(p, 2);")), "drop 1\ndrop 2\n");
    let (ok, _, err) = flint("run --interp", &src.replace("LAST", ""));
    assert!(ok && err.contains("memory leak: 1 heap block(s)"), "{err}");
    let (ok, _, err) = flint("run --interp", &src.replace("LAST", "alloc::dealloc(p, 3);"));
    assert!(!ok && err.contains("the memory has 2 place(s), not 3"), "{err}");
    let (ok, _, err) = flint("run --interp", &src.replace("LAST", "alloc::dealloc(p, 2); alloc::dealloc(p, 2);"));
    assert!(!ok && err.contains("already given back"), "{err}");
}

/// A program may declare C's `malloc` and `free` itself and use the heap too.
#[test]
fn own_malloc_and_free_next_to_the_heap() {
    if !has_clang() {
        return;
    }
    let out = run_native(
        r#"
use std::heap::{Box, List};
extern "C" *mut u8 fn malloc(usize n);
extern "C" void fn free(*mut u8 p);
void fn main() {
    l := own List<i32>::of([1, 2]);
    b := own Box::new(5);
    unsafe { p := malloc(4); *p = 7; println("{0} {1} {2}", *p, l, b); free(p); }
}
"#,
    );
    assert_eq!(out, "7 [1, 2] 5\n");
}

/// A panic in a `#[trackCaller]` function is reported where it was called, through more of them too.
#[test]
fn track_caller_reports_the_call() {
    let src = r#"
struct L { i32 n; }
impl L {
    #[trackCaller]
    pub i32 fn at(this, i32 i) {
        if (i >= this.n) { panic("index {0}", i); }
        return i;
    }
    #[trackCaller]
    pub i32 fn at2(this, i32 i) {
        return this.at(i);
    }
}
#[trackCaller]
i32 fn dec(u8 x) { return (i32)(x - 5); }
i32 fn call(i32 fn(u8) f) { return f(1); }
void fn main() {
    l := own L { n = 3 };
    println("{0}", l.at(2));
    WHAT
}
"#;
    let line = src.lines().position(|l| l.contains("WHAT")).unwrap() + 1;
    for (what, message) in [("l.at(5);", "index 5"), ("l.at2(6);", "index 6"), ("dec(1);", "overflow")] {
        let program = src.replace("WHAT", what);
        for cmd in ["run", "run --interp"] {
            if cmd == "run" && !has_clang() {
                continue;
            }
            let (ok, _, err) = flint(cmd, &program);
            assert!(!ok && err.contains(message) && err.contains(&format!(".fl:{line}:")), "{cmd} {what}: {err}");
        }
    }
    let list = "use std::heap::List;\nvoid fn main() {\n    mut l := own List<i32>::new();\n    l.remove(3);\n}\n";
    let (ok, _, err) = flint("run --interp", list);
    assert!(!ok && err.contains("List::remove: index 3 is out of bounds (length 0)") && err.contains(".fl:4:"), "{err}");
}

#[test]
fn unsafe_errors() {
    let err = error("unsafe i32 fn f() { return 1; }\nvoid fn main() { x := f(); }\n");
    assert!(err.contains("`f` is an `unsafe fn`, so it can be called only inside `unsafe { }`"), "{err}");
    // The body of an `unsafe fn` is not `unsafe` by itself.
    let err = error("unsafe i32 fn f() { return 1; }\nunsafe i32 fn g() { return f(); }\nvoid fn main() { }\n");
    assert!(err.contains("`f` is an `unsafe fn`"), "{err}");
    let err = error("void fn main() { a := [1, 2]; p := &raw const a[0]; s := p[0..<2]; }\n");
    assert!(err.contains("making a slice from a pointer is only allowed inside `unsafe { ... }`"), "{err}");
    let err = error("trait T { void fn f(this); }\nstruct S { i32 x; }\nimpl T for S { unsafe void fn f(this) { } }\nvoid fn main() { }\n");
    assert!(err.contains("method `f` cannot be `unsafe`: it is not `unsafe` in trait `T`"), "{err}");
    let err = error("use std::heap::String;\nvoid fn main() { a := [b'a', 0]; s := own String::fromC(&a[0]); }\n");
    assert!(err.contains("fromC` is an `unsafe fn`"), "{err}");
}

#[test]
fn clone_errors() {
    let drop = "struct D { i32 n; }\nimpl Drop for D { void fn drop(mut this) { } }\nstruct E { D d; i32 x; }\n";
    let err = error(&format!("{drop}void fn main() {{ e := own E {{ d = D {{ n = 1 }}, x = 2 }}; f := own e.copy(); }}\n"));
    assert!(err.contains("a `E` cannot be copied: it does not have the trait `Clone`") && err.contains("impl Clone for D"), "{err}");
    let err = error("own T fn dup<T>(T x) { return x.copy(); }\nvoid fn main() { }\n");
    assert!(err.contains("where T : Clone"), "{err}");
    let err = error(&format!("{drop}own T fn dup<T>(T x) where T : Clone {{ return x.copy(); }}\nvoid fn main() {{ e := own D {{ n = 1 }}; f := own dup(e); }}\n"));
    assert!(err.contains("`D` does not have the trait `Clone`, which `T` of `dup` needs"), "{err}");
    let err = error("struct F { i32 a; }\nimpl F { own F fn copy(this) { return F { a = 1 }; } }\nvoid fn main() { }\n");
    assert!(err.contains("`copy` is a built-in method of every type"), "{err}");
}

#[test]
fn align_errors() {
    let err = error("#[align(3)] struct A { u8 a; }\nvoid fn main() { }\n");
    assert!(err.contains("power of two"), "{err}");
    let err = error("#[align(16)] #[packed] struct A { u8 a; }\nvoid fn main() { }\n");
    assert!(err.contains("packed"), "{err}");
    let err = error("#[align(16)] struct A { u8 a; }\n#[packed] struct B { A a; }\nvoid fn main() { }\n");
    assert!(err.contains("packed"), "{err}");
}

/// A private field or method of a wrapper does not hide what the value inside
/// has under the same name (like Rust); methods work on fields behind `Deref`.
#[test]
fn private_names_do_not_hide_the_value_inside() {
    let out = run_both(
        r#"use std::heap::{Box, List};
struct P { i32 data; i32 count; String bytes; }
impl P { i32 fn cap(this) { return this.data * 10; } void fn putAt(mut this, i32 v) { this.count = v; } }
trait Total { i32 fn makeRoom(this); }
impl Total for i32[] { i32 fn makeRoom(this) { mut s := 0; foreach (x in this) { s += x; } return s; } }
void fn bump(mut i32 x) { x += 100; }
void fn main() {
    mut b := own Box::new(own P { data = 4, count = 5, bytes = own String::from("hi") });
    b.data = 7;
    b.data += 1;
    bump(mut b.data);
    b.bytes.append("!");
    t := b.bytes;
    println("{0} {1} {2} {3}", b.data, b.count, b.cap(), t);
    b.putAt(3);
    println("{0}", b.count);
    mut l := own List<i32>::new();
    l.push(1); l.push(2);
    println("{0}", l.makeRoom());
    mut bb := own Box::new(own b);
    bb.data = 1;
    println("{0} {1}", bb.data, bb.cap());
}
"#,
    );
    assert_eq!(out, "108 5 1080 hi!\n3\n3\n1 10\n");
    let out = run_both(
        r#"use std::heap::{Box, List};
struct V { i32 x; }
impl V { i32 fn read(this) { return this.x; } void fn step(mut this) { this.x += 1; } }
struct P { V pos; String txt; List<String> names; }
void fn main() {
    mut b := own Box::new(own P { pos = V { x = 1 }, txt = own String::from("hi"), names = own List<String>::new() });
    println("{0} {1}", b.pos.read(), b.txt.len());
    b.pos.step();
    println("{0}", b.pos.read());
}
"#,
    );
    assert_eq!(out, "1 2\n2\n");
    let out = run_both(
        r#"use std::heap::{Box, List};
struct V { i32 x; }
impl V { void fn step(mut this) { this.x += 1; } }
struct R { V[2] rows; List<String> names; }
struct W { R r; }
impl Deref for W { type Target = R; R fn deref(this) { return this.r; } }
void fn main() {
    mut b := own Box::new(own R { rows = [V { x = 1 }, V { x = 5 }], names = own List<String>::new() });
    b.rows[1].step();
    b.names.push(own String::from("a"));
    b.names[0].append("c");
    println("{0} {1} {2}", b.rows[1].x, b.names[0], b.names.len());
}
"#,
    );
    assert_eq!(out, "6 ac 1\n");
    let e = error("use std::heap::List;\nvoid fn main() { l := own List<i32>::new(); println(\"{0}\", l.count); }\n");
    assert!(e.contains("is private"), "{e}");
}

/// A `mut T[] fn` gives the slice itself, also when the compiler optimizes.
#[test]
fn hash_map_overwrites_in_release() {
    if !has_clang() {
        return;
    }
    let src = r#"
use std::heap::HashMap;
void fn main() {
    mut m := own HashMap<String, i32>::new();
    foreach (i in 0..<100) { m.insert(own string::format("k{0}", i % 10), i); }
    println("{0} {1}", m.len(), m.get("k7").or(0));
}
"#;
    let (ok, out, err) = flint("run --release", src);
    assert!(ok, "{err}");
    assert_eq!(out, "10 97\n");
}

/// 32-bit ARM cannot keep the promise of `#[align(16)]` yet.
#[test]
fn align_16_on_arm() {
    if !has_clang() {
        return;
    }
    let src = "#[align(16)]\nstruct A { i32 x; }\nvoid fn main() { a := own A { x = 1 }; println(\"{0}\", a.x); }\n";
    let (ok, _, err) = flint("build --target armv7-unknown-linux-gnueabihf", src);
    assert!(!ok && err.contains("not supported on 32-bit ARM"), "{err}");
}
