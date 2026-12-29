//! `std::sync`: `Atomic<T>`, `Mutex<T>` (with its guard) and `OnceLock<T>`,
//! values that can be changed through a non-`mut` `static`.

const TAG: &str = "sync";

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

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a one-file program: (success, stdout, stderr).
fn run_mode(src: &str, interp: bool) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_{}_test_{}_{n}", TAG, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.arg("run");
    if interp {
        cmd.arg("--interp");
    }
    let out = cmd.arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (with clang) natively: both must
/// succeed with the same output; gives the output.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run_mode(src, true);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(src, false);
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
        assert!(nok, "native run failed:\n{nerr}");
        assert_eq!(out, nout, "native output differs");
    }
    out
}

/// A program that runs into a runtime error (in both): the interpreter's stderr.
fn run_fails(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected a runtime error");
    if have_clang() {
        let (nok, _, nerr) = run_mode(src, false);
        assert!(!nok, "expected a native runtime error");
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
    }
    err
}

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}

#[test]
fn atomic_counter_in_a_static() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
static Atomic<i32> TICKS = own Atomic::new(0);
void fn tick() { TICKS.fetchAdd(1, Ordering::SeqCst); }
void fn main() {
    for (mut i := 0; i < 5; i++) { tick(); }
    println("{0}", TICKS.load(Ordering::SeqCst));
    println("{0}", TICKS.swap(100, Ordering::SeqCst));
    println("{0}", TICKS.fetchSub(1, Ordering::SeqCst));
    println("{0}", TICKS.load(Ordering::SeqCst));
}
"#);
    assert_eq!(out, "5\n5\n100\n99\n");
}

#[test]
fn atomic_compare_exchange_and_bits() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
static Atomic<u8> FLAGS = own Atomic::new(250);
void fn main() {
    a := own Atomic::new(7);
    match (a.compareExchange(7, 8, Ordering::SeqCst)) {
        Ok(old) => { println("ok {0}", old); }
        Err(cur) => { println("err {0}", cur); }
    }
    match (a.compareExchange(7, 9, Ordering::SeqCst)) {
        Ok(old) => { println("ok {0}", old); }
        Err(cur) => { println("err {0}", cur); }
    }
    println("{0}", FLAGS.fetchAdd(10, Ordering::SeqCst));
    println("{0}", FLAGS.load(Ordering::SeqCst));
    println("{0}", FLAGS.fetchOr(1, Ordering::SeqCst));
    println("{0}", FLAGS.fetchAnd(2, Ordering::SeqCst));
    println("{0}", FLAGS.fetchXor(3, Ordering::SeqCst));
    println("{0}", FLAGS.load(Ordering::SeqCst));
    b := own Atomic::new(false);
    println("{0}", b.fetchOr(true, Ordering::SeqCst));
    println("{0}", b.load(Ordering::SeqCst));
    println("{0}", b.isLockFree());
}
"#);
    assert_eq!(out, "ok 7\nerr 8\n250\n4\n4\n5\n0\n3\nfalse\ntrue\ntrue\n");
}

#[test]
fn atomic_of_float_enum_and_copy_struct() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
enum Mode { Idle, Run, Stop, }
copy struct P { i32 x; i32 y; }
static Atomic<Mode> MODE = own Atomic::new(Mode::Idle);
void fn main() {
    f := own Atomic::new(1.5);
    f.fetchAdd(2.25, Ordering::SeqCst);
    println("{0}", f.load(Ordering::SeqCst));
    MODE.store(Mode::Run, Ordering::SeqCst);
    println("{0}", MODE.load(Ordering::SeqCst) == Mode::Run);
    println("{0}", MODE.isLockFree());
    p := own Atomic::new(P { x = 1, y = 2 });
    p.store(P { x = 3, y = 4 }, Ordering::SeqCst);
    v := p.load(Ordering::SeqCst);
    println("{0}", v.x + v.y);
    match (p.compareExchange(P { x = 3, y = 4 }, P { x = 5, y = 6 }, Ordering::SeqCst)) {
        Ok(_) => { println("swapped"); }
        Err(_) => { println("not"); }
    }
    println("{0}", p.load(Ordering::SeqCst).y);
    println("{0}", p.isLockFree());
}
"#);
    assert_eq!(out, "3.75\ntrue\ntrue\n7\nswapped\n6\nfalse\n");
}

#[test]
fn atomic_checks() {
    let err = check_err(r#"
use std::sync::{Atomic, Ordering};
const Atomic<i32> BAD = own Atomic::new(0);
void fn main() {
    b := own Atomic::new(true);
    b.fetchAdd(true, Ordering::SeqCst);
    f := own Atomic::new(1.5);
    f.fetchOr(2.0, Ordering::SeqCst);
    c := own b.copy();
    println("{0}", BAD.load(Ordering::SeqCst));
}
"#);
    assert!(err.contains("`BAD` cannot be a `const`"), "{err}");
    // `fetchAdd` comes from `impl<T> Atomic<T> where T : Copy, Add<T>, Sub<T>`.
    assert!(err.contains("`bool` does not have the trait `Add`, which `T` of the `impl` of method `fetchAdd` needs"), "{err}");
    assert!(err.contains("`f64` does not have the trait `BitOr`, which `T` of the `impl` of method `fetchOr` needs"), "{err}");
    assert!(err.contains("cannot be copied"), "{err}");
}

#[test]
fn atomic_needs_a_copy_type() {
    let err = check_err(r#"
use std::sync::{Atomic, Ordering};
use std::heap::String;
void fn main() {
    a := own Atomic::new(own String::from("x"));
}
"#);
    assert!(err.contains("Copy"), "{err}");
}

#[test]
fn mutex_guard_unlocks_at_the_end_of_its_block() {
    let out = run_ok(r#"
use std::sync::Mutex;
use std::heapless::List;
static Mutex<List<i32, 8>> DATA = own Mutex::new(own List<i32, 8>::new());
void fn add(i32 x) {
    mut g := own DATA.lock().unwrap();
    g.push(x);
    if (g.len() > 2) { return; }
    println("{0}", DATA.isLocked());
}
void fn main() {
    add(1);
    add(2);
    add(3);
    println("{0}", DATA.isLocked());
    g := own DATA.lock().unwrap();
    println("{0}", g.len());
    foreach (x in g.slice()) { println("{0}", x); }
}
"#);
    assert_eq!(out, "true\ntrue\nfalse\n3\n1\n2\n3\n");
}

#[test]
fn mutex_with_struct_and_heap_value() {
    let out = run_ok(r#"
use std::sync::Mutex;
use std::heap::{List, String};
struct Stats { i32 count; String last; }
impl Stats { void fn note(mut this, string s) { this.count++; this.last = own String::from(s); } }
void fn main() {
    m := own Mutex::new(own Stats { count = 0, last = own String::from("-") });
    if (true) {
        mut g := own m.lock().unwrap();
        g.note("a");
        g.note("b");
    }
    g := own m.lock().unwrap();
    println("{0}", g.count);
    println("{0}", g.last);
    l := own Mutex::new(own List<i32>::new());
    mut h := own l.lock().unwrap();
    h.push(4);
    println("{0}", h.len());
}
"#);
    assert_eq!(out, "2\nb\n1\n");
}

#[test]
fn locking_twice_is_a_deadlock() {
    let err = run_fails(r#"
use std::sync::Mutex;
static Mutex<i32> M = own Mutex::new(0);
void fn main() {
    a := own M.lock().unwrap();
    b := own M.lock().unwrap();
}
"#);
    assert!(err.contains("the Mutex is already locked"), "{err}");
}

#[test]
fn guard_borrows_its_mutex() {
    let err = check_err(r#"
use std::sync::{Mutex, MutexGuard};
struct C { i32 hp; }
own MutexGuard<C> fn leak() {
    m := own Mutex::new(own C { hp = 1 });
    return m.lock().unwrap();
}
void fn main() {
    mut m := own Mutex::new(own C { hp = 1 });
    mut g := own m.lock().unwrap();
    m = own Mutex::new(own C { hp = 2 });
    g.hp = 3;
    h := own g.copy();
}
"#);
    assert!(err.contains("cannot return a borrow of the local variable `m`"), "{err}");
    assert!(err.contains("cannot change `m` because it is borrowed"), "{err}");
    assert!(err.contains("cannot be copied"), "{err}");
}

#[test]
fn guard_changes_need_mut() {
    let err = check_err(r#"
use std::sync::Mutex;
struct C { i32 hp; }
static Mutex<C> M = own Mutex::new(own C { hp = 0 });
void fn main() {
    g := own M.lock().unwrap();
    g.hp = 3;
}
"#);
    assert!(err.contains("`g`"), "{err}");
}

#[test]
fn once_lock_runs_init_once() {
    let out = run_ok(r#"
use std::sync::OnceLock;
use std::heap::String;
struct Config { i32 size; String name; }
own Config fn load() {
    println("loading");
    return Config { size = 42, name = own String::from("demo") };
}
static OnceLock<Config> CONFIG = own OnceLock::new();
static OnceLock<i32> NUM = own OnceLock::new();
void fn main() {
    println("{0}", CONFIG.isSet());
    c := CONFIG.getOrInit(load);
    println("{0}", c.size);
    println("{0}", CONFIG.getOrInit(load).name);
    println("{0}", CONFIG.isSet());
    match (NUM.set(5)) { Ok(_) => { println("set"); } Err(v) => { println("already {0}", v); } }
    match (NUM.set(6)) { Ok(_) => { println("set"); } Err(v) => { println("already {0}", v); } }
    println("{0}", NUM.get());
}
"#);
    assert_eq!(out, "false\nloading\n42\ndemo\ntrue\nset\nalready 6\n5\n");
}

#[test]
fn once_lock_get_before_set_stops() {
    let err = run_fails(r#"
use std::sync::OnceLock;
static OnceLock<i32> NUM = own OnceLock::new();
void fn main() {
    println("{0}", NUM.get());
}
"#);
    assert!(err.contains("the value was not set yet"), "{err}");
}

#[test]
fn own_fn_parameter_type() {
    let out = run_ok(r#"
use std::heap::String;
own String fn mk() { return String::from("x"); }
void fn call(own String fn() f) { s := own f(); println("{0}", s); }
void fn main() { call(mk); }
"#);
    assert_eq!(out, "x\n");
}

#[test]
fn sync_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/sync.fl")).unwrap();
    let out = run_ok(&src);
    assert!(out.contains("Jan has 16 hp"), "{out}");
    assert_eq!(out.matches("loading the configuration").count(), 1, "{out}");
    assert!(out.contains("2 events, 2 in the log"), "{out}");
}

#[test]
fn star_on_a_guard() {
    let out = run_ok(r#"
use std::sync::Mutex;
use std::heapless::List;
static Mutex<i32> COUNT = own Mutex::new(0);
static Mutex<List<i32, 8>> DATA = own Mutex::new(own List<i32, 8>::new());
void fn bump() {
    mut g := own COUNT.lock().unwrap();
    *g += 1;
}
void fn main() {
    bump();
    bump();
    if (true) {
        mut g := own COUNT.lock().unwrap();
        *g = *g * 10;
    }
    g := own COUNT.lock().unwrap();
    x := *g;
    println("{0}", x);
    mut d := own DATA.lock().unwrap();
    (*d).push(5);
    println("{0}", (*d).len());
}
"#);
    assert_eq!(out, "20\n1\n");
}

#[test]
fn lazy_lock_makes_its_value_on_first_use() {
    let out = run_ok(r#"
use std::sync::{LazyLock, Mutex};
use std::heap::List;
struct Config { i32 level; String name; }
own Config fn load() {
    println("loading");
    return Config { level = 3, name = own String::from("prod") };
}
i32[4] fn squares() {
    println("table");
    return [0, 1, 4, 9];
}
own Mutex<List<i32>> fn makeLog() {
    return Mutex::new(own List<i32>::new());
}
static LazyLock<Config> CONFIG = own LazyLock::new(load);
static LazyLock<i32[4]> TABLE = own LazyLock::new(squares);
static LazyLock<Mutex<List<i32>>> LOG = own LazyLock::new(makeLog);
i32 fn answer() { return 6 * 7; }
static LazyLock<i32> ANSWER = own LazyLock::new(answer);
void fn main() {
    println("start");
    println("{0}", CONFIG.isInit());
    println("{0}", CONFIG.level);
    println("{0}", CONFIG.name);
    println("{0}", CONFIG.isInit());
    c := *CONFIG;
    println("{0}", c.level);
    println("{0}", (*TABLE)[3]);
    x := (*TABLE)[2];
    println("{0}", x);
    {
        mut g := own LOG.lock().unwrap();
        g.push(7);
        g.push(8);
    }
    println("{0}", LOG.lock().unwrap().len());
    println("{0}", *ANSWER + 1);
}
"#);
    assert_eq!(out, "start\nfalse\nloading\n3\nprod\ntrue\n3\ntable\n9\n4\n2\n43\n");
}

#[test]
fn lazy_lock_that_uses_itself_stops() {
    let err = run_fails(r#"
use std::sync::LazyLock;
i32 fn make() { return *SELF + 1; }
static LazyLock<i32> SELF = own LazyLock::new(make);
void fn main() {
    println("{0}", *SELF);
}
"#);
    assert!(err.contains("uses the same LazyLock"), "{err}");
}

#[test]
fn lazy_lock_cannot_be_a_const() {
    let err = check_err(r#"
use std::sync::LazyLock;
i32 fn make() { return 1; }
const LazyLock<i32> X = own LazyLock::new(make);
void fn main() { println("{0}", *X); }
"#);
    assert!(err.contains("cannot be a `const`"), "{err}");
}

#[test]
fn heap_list_and_string_in_a_static() {
    let out = run_ok(r#"
use std::sync::Mutex;
use std::heap::List;
static Mutex<List<i32>> LOG = own Mutex::new(own List<i32>::new());
static Mutex<String> TEXT = own Mutex::new(own String::new());
void fn add(i32 x) {
    mut g := own LOG.lock().unwrap();
    g.push(x);
}
void fn main() {
    println("{0}", LOG.lock().unwrap().capacity());
    add(1);
    add(2);
    println("{0}", LOG.lock().unwrap().len());
    {
        mut t := own TEXT.lock().unwrap();
        t.append("ahoj");
    }
    println("{0}", *TEXT.lock().unwrap());
}
"#);
    assert_eq!(out, "0\n2\nahoj\n");
}

#[test]
fn atomic_used_like_a_value() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
static Atomic<i32> C = own Atomic::new(0);
struct S { Atomic<u32> n; }
void fn main() {
    C = 5;
    C++;
    C += 10;
    C -= 2;
    x := C;
    println("{0}", x);
    println("{0}", C);
    if (C > 10) { println("big"); }
    ++C;
    println("{0}", C.load(Ordering::SeqCst));
    s := S { n = own Atomic::new(1) };
    s.n += 4;
    s.n--;
    println("{0}", s.n * 2);
    mut a := own Atomic::new(1.5);
    a += 1.0;
    println("{0}", a);
    b := own Atomic::new(false);
    b = true;
    println("{0}", b);
}
"#);
    assert_eq!(out, "14\n14\nbig\n15\n8\n2.5\ntrue\n");
}

#[test]
fn atomic_used_twice_in_one_statement() {
    for (code, msg) in [
        ("C = C + 1;", "`C` is used twice in one statement"),
        ("x := C + C;", "used twice in one statement"),
        ("C += C;", "used twice in one statement"),
        ("println(\"{0}\", C.load(Ordering::SeqCst) + C);", "used twice in one statement"),
        ("C *= 2;", "`*=` needs `MulAssign`"),
        ("x := C++;", "has no value"),
        ("B++;", "`++` needs `AddAssign` on `std::sync::Atomic<bool>`"),
    ] {
        let err = check_err(&format!(
            "use std::sync::{{Atomic, Ordering}};\nstatic Atomic<i32> C = own Atomic::new(0);\nstatic Atomic<bool> B = own Atomic::new(false);\nvoid fn main() {{\n    {code}\n}}\n"
        ));
        assert!(err.contains(msg), "{code}:\n{err}");
    }
}

/// The operator traits are for every type, not only `Atomic`.
#[test]
fn operator_traits_on_own_types() {
    let out = run_ok(r#"
struct Reg { i32 bits; i32 writes; }
impl Get<i32> for Reg { i32 fn get(this) { return this.bits; } }
impl Set<i32> for Reg { void fn set(mut this, i32 value) { this.bits = value; this.writes++; } }
impl AddAssign<i32> for Reg { void fn addAssign(mut this, i32 value) { this.bits += value; this.writes++; } }
impl MulAssign<i32> for Reg { void fn mulAssign(mut this, i32 value) { this.bits *= value; this.writes++; } }
impl OneAccessPerStatement for Reg { }
void fn main() {
    mut r := own Reg { bits = 1, writes = 0 };
    r = 5;
    r += 2;
    r *= 3;
    r++;
    x := r;
    println("{0}", x);
    println("{0}", r.writes);
    if (r > 20) { println("big"); }
}
"#);
    assert_eq!(out, "22\n4\nbig\n");
    let err = check_err(r#"
struct Reg { i32 bits; }
impl Get<i32> for Reg { i32 fn get(this) { return this.bits; } }
impl Set<i32> for Reg { void fn set(mut this, i32 value) { this.bits = value; } }
impl OneAccessPerStatement for Reg { }
void fn main() {
    mut r := own Reg { bits = 1 };
    r = r + 1;
}
"#);
    assert!(err.contains("`r` is used twice in one statement") && err.contains("OneAccessPerStatement"), "{err}");
    let err = check_err(r#"
struct Reg { i32 bits; }
impl Set<i32> for Reg { i32 fn set(this, i32 value) { return value; } }
impl Get<i64> for Reg { i32 fn get(this) { return this.bits; } }
void fn main() { }
"#);
    assert!(err.contains("method `set` does not match trait `Set<i32>`"), "{err}");
    assert!(err.contains("method `get` does not match trait `Get<i64>`"), "{err}");
    // A non-`mut` variable cannot be changed through `mut this`.
    let err = check_err(r#"
struct Reg { i32 bits; }
impl Set<i32> for Reg { void fn set(mut this, i32 value) { this.bits = value; } }
void fn main() {
    r := own Reg { bits = 1 };
    r = 5;
}
"#);
    assert!(err.contains("not `mut`"), "{err}");
}

#[test]
fn atomic_memory_orders() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
static Atomic<i32> C = own Atomic::new(0);
static Atomic<bool> READY = own Atomic::new(false);
void fn main() {
    C.store(5, Ordering::Relaxed);
    C.fetchAdd(2, Ordering::AcqRel);
    println("{0}", C.load(Ordering::Acquire));
    READY.store(true, Ordering::Release);
    println("{0}", READY.load(Ordering::Acquire));
    println("{0}", C.swap(1, Ordering::Relaxed));
    match (C.compareExchange(1, 9, Ordering::Release)) { Ok(o) => { println("{0}", o); } Err(e) => { println("{0}", e); } }
    println("{0}", C.load(Ordering::SeqCst));
}
"#);
    assert_eq!(out, "7\ntrue\n7\n1\n9\n");
    for (code, msg) in [
        ("C.load();", "takes 1 argument(s), but 0 were given"),
        ("C.fetchAdd(1);", "takes 2 argument(s), but 1 were given"),
    ] {
        let err = check_err(&format!("use std::sync::{{Atomic, Ordering}};\nstatic Atomic<i32> C = own Atomic::new(0);\nvoid fn main() {{\n    {code}\n}}\n"));
        assert!(err.contains(msg), "{code}:\n{err}");
    }
    // The operators need no `Ordering` (always `SeqCst`).
    let out = run_ok("use std::sync::Atomic;\nstatic Atomic<i32> C = own Atomic::new(0);\nvoid fn main() {\n    C += 3;\n    C++;\n    println(\"{0}\", C);\n}\n");
    assert_eq!(out, "4\n");
}

#[test]
fn atomic_functions_and_own_inner_mut_types() {
    // The same building blocks as std::sync, written in a program.
    let out = run_ok(r#"
struct Counter { u32 hits; Ordering order; }
impl InnerMut for Counter { }
unsafe impl Sync for Counter { }
impl Counter {
    void fn hit(this) { unsafe { atomicAdd((*mut u32)&this.hits, 1, this.order); } }
    u32 fn get(this) { unsafe { return atomicLoad(&this.hits, Ordering::Acquire); } }
}
static Counter C = Counter { hits = 0, order = Ordering::Relaxed };
void fn main() {
    C.hit();
    C.hit();
    println("{0}", C.get());
    mut i64 x = 5;
    unsafe {
        println("{0}", atomicSwap(&mut x, 7, Ordering::SeqCst));
        match (atomicCompareExchange(&mut x, 7, 9, Ordering::AcqRel)) { Ok(o) => { println("{0}", o); } Err(e) => { println("{0}", e); } }
        println("{0}", atomicIsLockFree(&x));
    }
    println("{0}", x);
}
"#);
    assert_eq!(out, "2\n5\n7\ntrue\n9\n");
    let err = check_err("void fn main() { mut x := 1; atomicAdd(&mut x, 1, Ordering::SeqCst); }");
    assert!(err.contains("is an `unsafe fn`, so it can be called only inside `unsafe { }`"), "{err}");
    let err = check_err("extern i32 fn magic<T>(T x);\nvoid fn main() { }");
    assert!(err.contains("only in the standard library"), "{err}");
}

/// `fetchAdd` and friends come from impls with bounds (`where T : Copy, Add<T>, Sub<T>`);
/// numbers and `bool` have the operator traits from the compiler.
#[test]
fn atomic_fetch_methods_follow_bounds() {
    let out = run_ok(r#"
use std::sync::{Atomic, Ordering};
T fn bump<T>(Atomic<T> a, T by) where T : Copy, Add<T>, Sub<T> {
    return a.fetchAdd(by, Ordering::SeqCst);
}
void fn main() {
    a := own Atomic::new(1);
    println("{0}", bump(a, 2));
    println("{0}", a.load(Ordering::SeqCst));
    f := own Atomic::new(1.5);
    println("{0}", bump(f, 1.0));
    println("{0}", f);
    m := own Atomic::new((u8)6);
    m.fetchAnd(3, Ordering::SeqCst);
    println("{0}", m);
}
"#);
    assert_eq!(out, "1\n3\n1.5\n2.5\n2\n");
    let err = check_err(r#"
use std::sync::{Atomic, Ordering};
T fn bump<T>(Atomic<T> a, T by) where T : Copy, Add<T>, Sub<T> {
    return a.fetchAdd(by, Ordering::SeqCst);
}
void fn main() {
    b := own Atomic::new(true);
    bump(b, true);
}
"#);
    assert!(err.contains("`bool` does not have the trait `Add`") && err.contains("only numbers have `+ - * / %`"), "{err}");
}

#[test]
fn a_panic_poisons_the_mutex() {
    let out = run_ok(r#"
use std::panic;
use std::sync::{LazyLock, Mutex, OnceLock};
static Mutex<i32> M = own Mutex::new(5);
static OnceLock<String> O = own OnceLock::new();
own String fn bad() { panic("bad init"); }
static LazyLock<String> L = own LazyLock::new(bad);
void fn main() {
    r := own panic::catchUnwind(void fn() => { mut g := own M.lock().unwrap(); *g = 100; panic("in lock"); });
    println("{0} {1} {2}", r.isErr(), M.isPoisoned(), M.isLocked());
    match (own M.lock()) { Ok(_) => { println("no"); } Err(e) => { g := own e.intoInner(); println("{0}", *g); } }
    M.clearPoison();
    { g := own M.lock().unwrap(); println("{0} {1}", *g, M.tryLock().isErr()); }
    x := own panic::catchUnwind(void fn() => { s := O.getOrInit(own String fn() => { panic("init"); }); });
    println("{0} {1}", x.isErr(), O.isSet());
    n := 7;
    println("{0}", O.getOrInit(own String fn() => string::format("n{0}", n)));
    y := own panic::catchUnwind(void fn() => { println("{0}", L.len()); });
    z := own panic::catchUnwind(void fn() => { println("{0}", L.len()); });
    println("{0} {1}", y.isErr(), z.isErr());
}
"#);
    assert_eq!(out, "true true false\n100\n100 true\ntrue false\nn7\ntrue true\n");
}

#[test]
fn condvar_waits_with_a_time_limit() {
    let out = run_ok(r#"
use std::sync::{Condvar, Mutex};
use std::time::Duration;
static Mutex<i32> M = own Mutex::new(5);
static Condvar C = own Condvar::new();
void fn main() {
    g := own M.lock().unwrap();
    h, late := own C.waitTimeout(own g, Duration::fromMillis(20)).unwrap();
    println("{0} {1}", *h, late);
    k := own C.waitWhile(own h, bool fn(mut i32 v) => { v++; return v < 6; }).unwrap();
    println("{0}", *k);
}
"#);
    assert_eq!(out, "5 true\n6\n");
}

#[test]
fn compound_assignment_locks_once() {
    let out = run_ok(r#"
use std::heap::Box;
use std::sync::Mutex;
struct P { i32 x; }
static Mutex<i32> M = own Mutex::new(5);
static Mutex<P> N = own Mutex::new(own P { x = 1 });
struct H { Box<i32> b; }
impl H { mut Box<i32> fn at(mut this) { println("at"); return this.b; } }
void fn main() {
    *M.lock().unwrap() += 1;
    (*N.lock().unwrap()).x *= 3;
    mut h := own H { b = own Box::new(1) };
    *h.at() += 5;
    println("{0} {1} {2}", *M.lock().unwrap(), N.lock().unwrap().x, *h.b);
}
"#);
    assert_eq!(out, "at\n6 3 6\n");
}

#[test]
fn an_own_guard_borrows_like_the_one_of_std() {
    let src = |body: &str| format!(r#"
struct Mx {{ i32 v; }}
struct Guard {{ &'a Mx m; }}
impl Mx {{ own Result<Guard, i32> fn lock(this) {{ return Ok(own Guard {{ m = &this }}); }} }}
void fn eat(own Mx m) {{ }}
{body}
"#);
    let err = check_err(&src("own Result<Guard, i32> fn leak() { m := own Mx { v = 1 }; return m.lock(); }\nvoid fn main() { }"));
    assert!(err.contains("cannot return a borrow of the local variable `m`"), "{err}");
    let err = check_err(&src("void fn main() { m := own Mx { v = 1 }; g := own m.lock().unwrap(); eat(own m); println(\"{0}\", g.m.v); }"));
    assert!(err.contains("because it is borrowed"), "{err}");
}
