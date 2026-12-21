//! Tests of the heap (`std::heap`: `Box<T>`, `List<T>`, `String`), of trait
//! `Drop` (values are cleaned up when their owner ends), of `std::heapless::String<N>`
//! and of the switches `--no-heap`, `--heap-limit`, `--heap-stats`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn strip(b: &[u8]) -> String {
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
}

/// Runs a one-file program (its folder has no `std`, so the std next to the
/// compiler is used): (success, stdout, stderr).
fn run(src: &str) -> (bool, String, String) {
    run_with(src, &[])
}

fn run_with(src: &str, flags: &[&str]) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_heap_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").args(flags).arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs a program that must succeed and free all its heap memory.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run(src);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    out
}

fn run_err(src: &str) -> String {
    let (ok, _, err) = run(src);
    assert!(!ok, "expected an error");
    err
}


// ----- Drop ------------------------------------------------------------------

const NOISY: &str = r#"
struct Noisy { string name; }
impl Drop for Noisy {
    void fn drop(mut this) { println("{0}", "drop " + this.name); }
}
own Noisy fn make(string n) { return Noisy { name = n }; }
void fn eat(own Noisy n) { println("{0}", "ate " + n.name); }
"#;

#[test]
fn drop_runs_when_the_owner_ends_in_reverse_order() {
    let out = run_ok(&format!("{NOISY}{}", r#"
void fn main() {
    a := own Noisy { name = "a" };
    b := own make("b");
    if (true) {
        c := own Noisy { name = "c" };
        println("block");
    }
    println("end");
}
"#));
    assert_eq!(out, "block\ndrop c\nend\ndrop b\ndrop a\n");
}

#[test]
fn a_moved_value_is_dropped_by_its_new_owner_only() {
    let out = run_ok(&format!("{NOISY}{}", r#"
void fn main() {
    a := own Noisy { name = "a" };
    b := own Noisy { name = "b" };
    eat(own a);
    c := own b;
    println("end");
}
"#));
    assert_eq!(out, "ate a\ndrop a\nend\ndrop b\n");
}

#[test]
fn a_value_moved_in_one_branch_is_dropped_once() {
    let src = format!("{NOISY}{}", r#"
void fn main() {
    a := own Noisy { name = "a" };
    if (COND) { eat(own a); }
    println("end");
}
"#);
    assert_eq!(run_ok(&src.replace("COND", "true")), "ate a\ndrop a\nend\n");
    assert_eq!(run_ok(&src.replace("COND", "false")), "end\ndrop a\n");
}

#[test]
fn assigning_drops_the_old_value() {
    let out = run_ok(&format!("{NOISY}{}", r#"
struct Holder { Noisy n; }
void fn main() {
    mut x := own Noisy { name = "1" };
    x = own Noisy { name = "2" };
    mut h := own Holder { n = Noisy { name = "3" } };
    h.n = own Noisy { name = "4" };
    println("end");
}
"#));
    assert_eq!(out, "drop 1\ndrop 3\nend\ndrop 4\ndrop 2\n");
}

#[test]
fn temporaries_and_loops_and_returns() {
    let out = run_ok(&format!("{NOISY}{}", r#"
i32 fn len(Noisy n) { return n.name == "temp" ? 4 : 0; }
own Noisy fn pass(own Noisy n) { return n; }
void fn main() {
    println("{0}", len(make("temp")));
    foreach (i in 0..<2) {
        t := own Noisy { name = i == 0 ? "loop0" : "loop1" };
    }
    k := own pass(own make("kept"));
    println("end");
}
"#));
    assert_eq!(out, "4\ndrop temp\ndrop loop0\ndrop loop1\nend\ndrop kept\n");
}

#[test]
fn try_cleans_up_the_function_it_leaves() {
    let out = run_ok(&format!("{NOISY}{}", r#"
Result<i32, string> fn twice(string text) {
    guard := own Noisy { name = "guard" };
    v := try i32::parse(text);
    return Ok(v * 2);
}
void fn main() {
    println("{0}", twice("x").isErr());
    println("{0}", twice("21").or(0));
}
"#));
    assert_eq!(out, "drop guard\ntrue\ndrop guard\n42\n");
}

#[test]
fn fields_are_dropped_after_the_struct() {
    let out = run_ok(&format!("{NOISY}{}", r#"
struct Pair { Noisy a; Noisy b; }
impl Drop for Pair {
    void fn drop(mut this) { println("{0}", "drop pair of " + this.a.name); }
}
void fn main() {
    p := own Pair { a = Noisy { name = "x" }, b = Noisy { name = "y" } };
}
"#));
    assert_eq!(out, "drop pair of x\ndrop x\ndrop y\n");
}

#[test]
fn drop_errors() {
    let err = run_err("copy struct A { i32 x; }\nimpl Drop for A { void fn drop(mut this) { } }\nvoid fn main() { }\n");
    assert!(err.contains("`A` is a `copy struct`, so it cannot have `Drop`"), "{err}");
    let err = run_err("enum A { X }\nimpl Drop for A { void fn drop(mut this) { } }\nvoid fn main() { }\n");
    assert!(err.contains("only a struct can have `Drop`"), "{err}");
    let err = run_err("struct A { i32 x; }\nimpl Drop for A { void fn drop(mut this) { } }\nvoid fn main() { mut a := own A { x = 1 }; a.drop(); }\n");
    assert!(err.contains("`drop` is called automatically and cannot be called by hand"), "{err}");
    // `this` is enough where the trait has `mut this`, but not `own this`.
    let err = run_err("struct A { i32 x; }\nimpl Drop for A { void fn drop(own this) { } }\nvoid fn main() { }\n");
    assert!(err.contains("does not match trait `Drop`"), "{err}");
}

// ----- Box -------------------------------------------------------------------

#[test]
fn box_basics() {
    let out = run_ok(r#"
use std::heap::Box;
struct P { i32 x; }
void fn main() {
    mut b := own Box<P>::new(own P { x = 1 });
    println("{0}", b.get().x);
    m := mut b.getMut();
    m.x = 7;
    println("{0}", b.get().x);
    b.set(own P { x = 8 });
    c := own b.copy();
    p := own b.take();
    println("{0}", p.x);
    println("{0}", c.get().x);
    n := own Box<i32>::new(5);
    println("{0}", n);
    println("{0}", n == Box::new(5));
}
"#);
    assert_eq!(out, "1\n7\n8\n8\n5\ntrue\n");
}

#[test]
fn recursive_enum_with_box() {
    let out = run_ok(r#"
use std::heap::Box;
enum Expr {
    Num(i32),
    Add(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
}
i32 fn eval(Expr e) {
    match (e) {
        Expr::Num(n) => { return n; }
        Expr::Add(a, b) => { return eval(a.get()) + eval(b.get()); }
        Expr::Mul(a, b) => { return eval(a.get()) * eval(b.get()); }
    }
}
own Expr fn tree(i32 depth) {
    if (depth == 0) { return Expr::Num(1); }
    return Expr::Add(own Box::new(own tree(depth - 1)), own Box::new(own tree(depth - 1)));
}
void fn main() {
    e := Expr::Add(own Box::new(own Expr::Num(2)), own Box::new(Expr::Mul(own Box::new(own Expr::Num(3)), own Box::new(own Expr::Num(4)))));
    println("{0}", eval(e));
    println("{0}", eval(tree(5)));
    match (tree(1)) {
        Expr::Add(a, b) => { println("{0}", eval(a.get())); }
        _ => { println("?"); }
    }
}
"#);
    assert_eq!(out, "14\n32\n1\n");
}

#[test]
fn box_borrow_is_checked() {
    let err = run_err("use std::heap::Box;\nstruct P { i32 x; }\nvoid fn main() { mut b := own Box<P>::new(own P { x = 1 }); v := b.get(); b.set(own P { x = 2 }); println(\"{0}\", v.x); }\n");
    assert!(err.contains("cannot lend `b` for changing because it is borrowed"), "{err}");
    let err = run_err("use std::heap::Box;\nvoid fn main() { b := Box<i32>::new(1); }\n");
    assert!(err.contains("must be marked `own`"), "{err}");
}

// ----- List ------------------------------------------------------------------

#[test]
fn list_grows_and_works_like_an_array() {
    let out = run_ok(r#"
use std::heap::List;
i32 fn sum(i32[] s) { mut t := 0; foreach (x in s) { t += x; } return t; }
void fn main() {
    mut l := own List<i32>::new();
    println("{0}", l.capacity());
    foreach (i in 1..10) { l.push(i); }
    println("{0}", l);
    println("{0}", l.len());
    println("{0}", l.capacity());
    println("{0}", l[0] + l[$]);
    l[1] = 20;
    foreach (mut x in l) { x *= 2; }
    println("{0}", l[0..2]);
    println("{0}", sum(l));
    println("{0}", l.pop());
    l.insert(0, 100);
    println("{0}", l.remove(1));
    println("{0}", l.contains(100));
    println("{0}", l.indexOf(6));
    l.clear();
    println("{0}", l.isEmpty());
    w := own List<string>::withCapacity(3);
    println("{0}", w.capacity());
}
"#);
    assert_eq!(out, "0\n[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]\n10\n16\n11\n[2, 40, 6]\n146\nSome(20)\n2\ntrue\nSome(2)\ntrue\n3\n");
}

#[test]
fn list_owns_its_values() {
    let out = run_ok(&format!("{NOISY}{}", r#"
use std::heap::List;
void fn main() {
    mut l := own List<Noisy>::new();
    l.push(own make("1"));
    l.push(own Noisy { name = "2" });
    l.push(own Noisy { name = "3" });
    x := own l.remove(0);
    println("{0}", "removed " + x.name);
    l.pop();
    println("end");
}
"#));
    assert_eq!(out, "removed 1\ndrop 3\nend\ndrop 1\ndrop 2\n");
}

#[test]
fn lists_of_lists_copy_and_compare() {
    let out = run_ok(r#"
use std::heap::List;
own List<i32> fn range(i32 n) {
    mut l := own List<i32>::new();
    foreach (i in 0..<n) { l.push(i); }
    return l;
}
void fn main() {
    mut List<List<i32>> grid = own List::new();
    grid.push(own range(2));
    grid.push(own List<i32>::of([5]));
    row := mut grid[1];
    row.push(6);
    c := own grid.copy();
    grid.clear();
    println("{0}", c);
    println("{0}", grid.isEmpty());
    println("{0}", range(3) == List::of([0, 1, 2]));
    println("{0}", range(4).len());
    foreach (x in own range(2)) { println("{0}", x); }
}
"#);
    assert_eq!(out, "[[0, 1], [5, 6]]\ntrue\ntrue\n4\n0\n1\n");
}

#[test]
fn list_errors() {
    let err = run_err("use std::heap::List;\nvoid fn main() { mut l := own List<i32>::of([1, 2]); s := l[0..1]; l.push(3); println(\"{0}\", s); }\n");
    assert!(err.contains("cannot lend `l` for changing because it is borrowed"), "{err}");
    let err = run_err("use std::heap::List;\nvoid fn main() { l := own List<i32>::of([1, 2]); println(\"{0}\", l[2]); }\n");
    assert!(err.contains("index 2 is out of bounds"), "{err}");
    let err = run_err("use std::heap::List;\nvoid fn main() { mut l := own List<i32>::new(); l.remove(0); }\n");
    assert!(err.contains("List::remove: index 0 is out of bounds (length 0)"), "{err}");
    let err = run_err("use std::heap::List;\nvoid fn main() { l := own List<i32>::new(); println(\"{0}\", l.block); }\n");
    assert!(err.contains("private"), "{err}");
}

// ----- String ----------------------------------------------------------------

#[test]
fn heap_string() {
    let out = run_ok(r#"
use std::heap::String;
void fn show(string s) { println("{0}", "[" + s + "]"); }
string fn same(string s) { return s; }
void fn main() {
    mut s := own String::from("Ahoj");
    s.append(" světe");
    show(s);
    println("{0}", s);
    println("{0}", s.len());
    println("{0}", same(s));
    mut t := own String::new();
    println("{0}", t.isEmpty());
    t.append(s);
    println("{0}", t == s);
    t.clear();
    println("{0}", t.len());
    println("{0}", string::format("<{0}>", s));
}
"#);
    assert_eq!(out, "[Ahoj světe]\nAhoj světe\n11\nAhoj světe\ntrue\ntrue\n0\n<Ahoj světe>\n");
}

#[test]
fn heapless_string() {
    let out = run_ok(r#"
use std::heapless::String;
void fn show(string s) { println("[{0}]", s); }
void fn main() {
    mut String<8> name = own String::from("Jan");
    name.append("ek");
    show(name);
    println("{0}", name.len());
    println("{0}", name.capacity());
    println("{0}", name.tryAppend("123456").isErr());
    println("{0}", name);
    println("{0}", name == String::from("Janek"));
    name.clear();
    println("{0}", name.isEmpty());
    println("{0}", String<2>::tryFrom("abc").isErr());
}
"#);
    assert_eq!(out, "[Janek]\n5\n8\ntrue\nJanek\ntrue\ntrue\ntrue\n");
    let err = run_err("use std::heapless::String;\nvoid fn main() { mut String<3> s = own String::from(\"ab\"); s.append(\"cd\"); }\n");
    assert!(err.contains("panic: String::append: 2 more bytes do not fit (length 2, capacity 3)"), "{err}");
}

#[test]
fn a_string_is_lent_only_to_read_text() {
    // Deref coercion (`impl Deref for String`): a `String` is lent as `string`, like Rust.
    let out = run_ok("use std::heap::String;\nvoid fn main() { s := own String::from(\"a\"); string t = s; println(\"{0}\", t); }\n");
    assert_eq!(out, "a\n");
    let err = run_err("void fn main() { n := 1; string s = own n.toString(); }\n");
    assert!(err.contains("expected `string`, found `String`"), "{err}");
    let err = run_err("use std::heap::String;\nvoid fn f(own string a) { }\nvoid fn main() { s := own String::from(\"a\"); f(own s); }\n");
    assert!(err.contains("`own` is not needed: `string` is copied automatically"), "{err}");
    assert!(err.contains("`f` only reads this argument"), "{err}");
}

// ----- the heap: switches -----------------------------------------------------

#[test]
fn out_of_memory_panics_or_gives_a_result() {
    let (ok, _, err) = run_with(
        "use std::heap::List;\nvoid fn main() { mut l := own List<i64>::new(); foreach (i in 0..<100) { l.push((i64)i); } }\n",
        &["--heap-limit", "200"],
    );
    assert!(!ok);
    assert!(err.contains("panic: out of memory"), "{err}");
    let (ok, out, err) = run_with(
        r#"
use std::heap::{List, Box};
void fn main() {
    mut l := own List<i64>::new();
    mut n := 0;
    while (true) {
        match (l.tryPush((i64)n)) {
            Ok(_) => { n++; }
            Err(v) => { println("{0}", string::format("full after {0}, {1} came back", n, v)); break; }
        }
    }
    println("{0}", Box<i64[32]>::tryNew([0; 32]).isErr());
}
"#,
        &["--heap-limit", "200"],
    );
    assert!(ok, "{err}");
    assert_eq!(out, "full after 16, 16 came back\ntrue\n");
}

#[test]
fn heap_stats_and_no_leaks() {
    let (ok, _, err) = run_with(
        "use std::heap::{Box, List};\nvoid fn main() { b := own Box<i32>::new(1); mut l := own List<i32>::new(); foreach (i in 0..<5) { l.push(i); } }\n",
        &["--heap-stats"],
    );
    assert!(ok, "{err}");
    assert!(err.contains("heap: 2 allocation(s), 2 free(s), 1 grow(s)"), "{err}");
    assert!(!err.contains("leak"), "{err}");
}

#[test]
fn no_heap_switch() {
    let (ok, _, err) = run_with("use std::heap::List;\nvoid fn main() { }\n", &["--no-heap"]);
    assert!(!ok);
    assert!(err.contains("the heap is turned off (`--no-heap`), so `std::heap` cannot be used"), "{err}");
    let (ok, out, err) = run_with("use std::heapless::List;\nvoid fn main() { mut l := own List<i32, 4>::new(); l.push(1); println(\"{0}\", l); }\n", &["--no-heap"]);
    assert!(ok, "{err}");
    assert_eq!(out, "[1]\n");
}

#[test]
fn old_module_names_and_extern() {
    let err = run_err("use std::collections::List;\nvoid fn main() { }\n");
    assert!(err.contains("`std::collections` was split into `std::heapless` and `std::heap`"), "{err}");
    let err = run_err("struct A { i32 x; }\nimpl A { extern i32 fn f(this); }\nvoid fn main() { }\n");
    assert!(err.contains("`extern` methods are only for the standard library for now"), "{err}");
    let err = run_err("struct A { i32 x; }\nimpl A { i32 fn f(this); }\nvoid fn main() { }\n");
    assert!(err.contains("method `f` needs a body"), "{err}");
}

#[test]
fn heap_example_runs() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/heap.fl");
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg("--interp").arg(&path).output().unwrap();
    assert!(out.status.success(), "{}", strip(&out.stderr));
    assert!(!strip(&out.stderr).contains("leak"), "{}", strip(&out.stderr));
}
