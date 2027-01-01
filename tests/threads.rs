//! `std::thread`, `std::sync::Arc`, `std::sync::mpsc` and the traits `Send` and `Sync`.


const TAG: &str = "threads";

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

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}

/// Runs the program in the interpreter and (with clang) natively, side by side: the
/// output is `want` in both. Gives what they wrote to stderr.
fn expect(src: &str, want: &str) -> Vec<String> {
    expect_n(src, 1, &|_| want.to_string())
}

/// `TIMES` in the program is `n`, and 20 times less in the interpreter, which is slow.
fn expect_n(src: &str, n: usize, want: &(dyn Fn(usize) -> String + Sync)) -> Vec<String> {
    let modes: &[bool] = if have_clang() { &[true, false] } else { &[true] };
    let times = |interp: bool| if interp { n.div_ceil(20) } else { n };
    std::thread::scope(|s| {
        let runs: Vec<_> = modes.iter().map(|&i| s.spawn(move || (i, run_mode(&src.replace("TIMES", &times(i).to_string()), i)))).collect();
        runs.into_iter()
            .map(|r| {
                let (interp, (ok, out, err)) = r.join().unwrap();
                assert!(ok, "interpreter: {interp}, it failed:\n{out}{err}");
                assert_eq!(out, want(times(interp)), "interpreter: {interp}\n{err}");
                assert!(!err.contains("leak"), "{err}");
                err
            })
            .collect()
    })
}

/// A program that ends with an error in both: what they wrote.
fn fails(src: &str) -> Vec<(String, String)> {
    let modes: &[bool] = if have_clang() { &[true, false] } else { &[true] };
    modes
        .iter()
        .map(|&interp| {
            let (ok, out, err) = run_mode(src, interp);
            assert!(!ok, "interpreter: {interp}, it should fail:\n{out}{err}");
            (out, err)
        })
        .collect()
}

#[test]
fn spawn_takes_a_closure_and_join_gives_its_result() {
    expect(r#"
use std::thread;
use std::sync::Atomic;
static Atomic<i32> HITS = own Atomic::new(0);
void fn worker() { for (mut i := 0; i < 1000; i++) { HITS += 1; } }
void fn main() {
    s := own String::from("hello");
    h := own thread::spawn(move usize fn() => { return s.len(); });
    println("{0}", h.join().unwrap());
    t := own thread::spawn(own String fn() => String::from("made there"));
    println("{0}", t.join().unwrap());
    a := own thread::spawn(worker);
    b := own thread::spawn(worker);
    a.join().unwrap();
    b.join().unwrap();
    println("{0}", HITS);
}
"#, "5\nmade there\n2000\n");
}

#[test]
fn a_panic_ends_only_its_thread() {
    let errs = expect(r#"
use std::thread;
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.n); } }
void fn main() {
    d := own D { n = 1 };
    t := own thread::spawn(move i32 fn() => { e := own d; if (e.n == 1) { panic("thread {0}", e.n); } return 5; });
    match (own t.join()) { Ok(x) => { println("{0}", x); } Err(e) => { println("caught {0}", e.message()); } }
    println("goes on");
}
"#, "drop 1\ncaught thread 1\ngoes on\n");
    for err in errs {
        assert!(err.contains("thread 1"), "the message is printed: {err}");
    }
}

#[test]
fn arc_shares_one_value() {
    // The value ends once, with its last owner; no memory is left behind.
    expect_n(r#"
use std::heap::List;
use std::sync::{Arc, Mutex};
use std::thread;
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.n); } }
void fn main() {
    total := own Arc::new(own Mutex::new(0));
    mut List<thread::JoinHandle<void>> hs = own List::new();
    for (mut i := 0; i < 8; i++) {
        mine := own total.copy();
        hs.push(own thread::spawn(move void fn() => { for (mut k := 0; k < TIMES; k++) { *mine.lock().unwrap() += 1; } }));
    }
    while (hs.len() > 0) { hs.pop().unwrap().join().unwrap(); }
    println("{0} {1}", *total.lock().unwrap(), total.strongCount());
    mut a := own Arc::new(own D { n = 1 });
    b := own a.copy();
    println("{0} {1} {2} {3}", a.strongCount(), a.ptrEq(b), b.n, a.getMut().isNone());
    drop(own b);
    match (a.getMut()) { Some(d) => { d.n = 2; } None => { println("no"); } }
    match (own a.tryUnwrap()) { Ok(d) => { println("alone {0}", d.n); } Err(_) => { println("no"); } }
    println("end");
}
"#, 10000, &|n| format!("{} 1\n2 true 1 true\nalone 2\ndrop 2\nend\n", 8 * n));
}

#[test]
fn arc_runs_in_the_interpreter() {
    let (ok, out, err) = run_mode(r#"
use std::sync::Arc;
void fn main() {
    a := own Arc::new(own String::from("text"));
    b := own a.copy();
    println("{0} {1} {2}", *b, b.len(), a.strongCount());
}
"#, true);
    assert!(ok && !err.contains("leak"), "{err}");
    assert_eq!(out, "text 4 2\n");
}

#[test]
fn condvar_wakes_a_waiting_thread() {
    expect(r#"
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
void fn main() {
    pair := own Arc::new((own Mutex::new(false), own Condvar::new()));
    other := own pair.copy();
    w := own thread::spawn(move void fn() => { *other.0.lock().unwrap() = true; other.1.notifyOne(); });
    mut g := own pair.0.lock().unwrap();
    while (!*g) { g = own pair.1.wait(own g).unwrap(); }
    println("ready {0}", *g);
    drop(own g);
    w.join().unwrap();
}
"#, "ready true\n");
}

#[test]
fn a_thread_that_panics_poisons_its_mutex() {
    expect(r#"
use std::sync::{Arc, Mutex};
use std::thread;
void fn main() {
    m := own Arc::new(own Mutex::new(1));
    mine := own m.copy();
    t := own thread::spawn(move void fn() => { mut g := own mine.lock().unwrap(); *g = 2; panic("half done"); });
    println("{0}", t.join().isErr());
    match (own m.lock()) { Ok(_) => { println("no"); } Err(e) => { println("{0}", *e.intoInner()); } }
}
"#, "true\n2\n");
}

#[test]
fn channels_send_values_to_one_receiver() {
    expect_n(r#"
use std::heap::List;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { println("drop {0}", this.n); } }
void fn main() {
    tx, rx := own mpsc::channel<String>();
    tx2 := own tx.copy();
    a := own thread::spawn(move void fn() => { for (mut i := 0; i < 3; i++) { tx.send(own string::format("a{0}", i)).unwrap(); } });
    a.join().unwrap();
    b := own thread::spawn(move void fn() => { tx2.send(own String::from("b")).unwrap(); });
    foreach (m in rx) { println("{0}", m); }
    b.join().unwrap();
    println("{0} {1}", rx.recv().isErr(), rx.tryRecv().isErr());

    s, r := own mpsc::channel<D>();
    println("{0}", r.recvTimeout(Duration::fromMillis(20)).isErr());
    s.send(own D { n = 1 }).unwrap();
    s.send(own D { n = 2 }).unwrap();
    { d := own r.recv().unwrap(); println("got {0}", d.n); }
    drop(own r);
    match (own s.send(own D { n = 3 })) { Ok(_) => {} Err(e) => { x := own e.intoInner(); println("back {0}", x.n); } }

    p, c := own mpsc::channel<i32>();
    mut List<thread::JoinHandle<void>> hs = own List::new();
    for (mut i := 0; i < 4; i++) {
        q := own p.copy();
        hs.push(own thread::spawn(move void fn() => { for (mut k := 0; k < TIMES; k++) { q.send(1).unwrap(); } }));
    }
    drop(own p);
    mut sum := 0;
    foreach (v in c) { sum += v; }
    println("{0}", sum);
}
"#, 25000, &|n| format!("a0\na1\na2\nb\ntrue true\ntrue\ngot 1\ndrop 1\ndrop 2\nback 3\ndrop 3\n{}\n", 4 * n));
}

#[test]
fn own_thread_safe_types_and_own_spawn() {
    // Nothing is reserved for std: an own cell with `unsafe impl Sync` and an own
    // function that asks for `Send` and `'static`.
    expect(r#"
use std::sync::Atomic;
use std::thread;
struct Counter { Atomic<i32> n; }
impl InnerMut for Counter { }
struct Raw { *mut i32 p; }
unsafe impl Send for Raw { }
own thread::JoinHandle<T> fn start<T, F>(own F f) where F : own T FnOnce(), Send, 'static where T : Send, 'static {
    return thread::spawn(own f);
}
unsafe impl Sync for Counter { }
static Counter C = Counter { n = own Atomic::new(0) };
void fn main() {
    mut i := 5;
    r := own Raw { p = &mut i };
    h := own start(move i32 fn() => { q := own r; C.n += 1; unsafe { return *q.p + 1; } });
    println("{0}", h.join().unwrap());
    println("{0}", C.n);
}
"#, "6\n1\n");
}

#[test]
fn a_closure_that_borrows_cannot_go_to_a_thread() {
    let err = check_err(r#"
use std::thread;
void fn main() {
    s := own String::from("x");
    a := own thread::spawn(void fn() => { println("{0}", s); });
}
"#);
    assert!(err.contains("borrows `s`, which ends sooner"), "{err}");
    assert!(err.contains("write `move` in front of the lambda"), "{err}");
    let err = check_err(r#"
use std::thread;
void fn main() {
    s := own String::from("x");
    a := own thread::spawn(move void fn() => { println("{0}", s); });
    println("{0}", s);
}
"#);
    assert!(err.contains("`s`"), "{err}");
    let err = check_err(r#"
use std::thread;
void fn cap(string s) { h := own thread::spawn(move void fn() => { println("{0}", s); }); }
void fn main() { cap("a"); }
"#);
    assert!(err.contains("'static"), "{err}");
}

#[test]
fn what_is_not_send_stays_in_its_thread() {
    let err = check_err(r#"
use std::sync::{Arc, Mutex};
use std::sync::mpsc;
use std::thread;
static Mutex<i32> M = own Mutex::new(0);
struct Raw { *mut i32 p; }
void fn main() {
    g := own M.lock().unwrap();
    c := own thread::spawn(move void fn() => { println("{0}", *g); });
    e := own thread::spawn(own Raw fn() => { return Raw { p = (*mut i32)0 }; });
    tx, rx := own mpsc::channel<i32>();
    q := own Arc::new(own rx);
    f := own thread::spawn(move bool fn() => { return q.recv().isOk(); });
}
"#);
    assert!(err.contains("it uses `g`, a `std::sync::MutexGuard<i32>`"), "{err}");
    assert!(err.contains("`Raw` cannot be given to another thread"), "{err}");
    assert!(err.contains("only one thread at a time may use a `std::sync::mpsc::Receiver<i32>`"), "{err}");
}

#[test]
fn a_static_needs_sync() {
    let err = check_err(r#"
struct H { *mut i32 p; }
static H X = H { p = (*mut i32)0 };
struct Cell { i32 v; }
impl InnerMut for Cell { }
static Cell C = own Cell { v = 1 };
void fn main() { }
"#);
    assert_eq!(err.matches("it does not have `Sync`").count(), 2, "{err}");
}

#[test]
fn send_and_static_bounds_of_own_functions() {
    let err = check_err(r#"
struct W { *mut i32 p; }
impl Send for W { }
struct V { i32 p; }
unsafe impl Printable for V { void fn write(this, mut Writer out) { } }
struct Bad<T> where T : 'static { T x; }
void fn main() { }
"#);
    assert!(err.contains("unsafe impl Send"), "{err}");
    assert!(err.contains("`unsafe`") && err.contains("Printable"), "{err}");
    assert!(err.contains("'static"), "{err}");
    let err = check_err(r#"
void fn go<F>(own F f) where F : void FnOnce(), Send, 'static { f(); }
void fn pass<F>(own F f) where F : void FnOnce() { go(own f); }
void fn main() { pass(void fn() => { }); }
"#);
    assert!(err.contains("add `where F : Send`"), "{err}");
    assert!(err.contains("must not borrow anything that may end"), "{err}");
}

#[test]
fn an_own_unsafe_trait() {
    let src = |word: &str| format!(r#"
unsafe trait Zeroed {{ }}
{word}impl Zeroed for i32 {{ }}
void fn need<T>(T x) where T : Zeroed {{ println("ok"); }}
void fn main() {{ need(5); }}
"#);
    let (ok, out, err) = run_mode(&src("unsafe "), true);
    assert!(ok, "{err}");
    assert_eq!(out, "ok\n");
    let err = check_err(&src(""));
    assert!(err.contains("unsafe impl"), "{err}");
}

#[test]
fn threads_example_runs() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/threads.fl")).unwrap();
    expect(&src, "200000\n5 letters\nthe thread failed: something went wrong\ntotal 5\ngot 1\ngot 4\ngot 9\n");
}

/// Threads that wait for each other: with sleeping, with an empty loop, with messages
/// there and back, and with a handle that is not joined.
#[test]
fn threads_run_while_others_wait() {
    expect(r#"
use std::heap::List;
use std::sync::{Atomic, LazyLock};
use std::sync::mpsc;
use std::thread;
use std::time;
static Atomic<i32> STEP = own Atomic::new(0);
static LazyLock<String> NAME = own LazyLock::new(slowly);
own String fn slowly() { println("made once"); time::sleep(30); return String::from("lazy"); }
void fn main() {
    // Four times 200 ms at the same time.
    start := time::now();
    mut List<thread::JoinHandle<usize>> hs = own List::new();
    for (mut i := 0; i < 4; i++) { hs.push(own thread::spawn(usize fn() => { time::sleep(200); return NAME.len(); })); }
    while (hs.len() > 0) { println("{0}", hs.pop().unwrap().join().unwrap()); }
    println("{0}", time::now() - start < 700);

    a := own thread::spawn(void fn() => { while (STEP.load(Ordering::SeqCst) != 1) { } STEP = 2; });
    STEP = 1;
    while (STEP.load(Ordering::SeqCst) != 2) { }
    a.join().unwrap();

    ask, questions := own mpsc::channel<i32>();
    answer, answers := own mpsc::channel<i32>();
    b := own thread::spawn(move void fn() => { foreach (q in questions) { answer.send(q * q).unwrap(); } });
    mut sum := 0;
    for (mut i := 0; i < 100; i++) { ask.send(i).unwrap(); sum += answers.recv().unwrap(); }
    drop(own ask);
    b.join().unwrap();
    println("{0}", sum);

    c := own thread::spawn(void fn() => { time::sleep(60000); println("never"); });
    println("{0}", c.isFinished());
}
"#, "made once\n4\n4\n4\n4\ntrue\n328350\nfalse\n");
}

/// What std::thread is made of is for everyone, also in the interpreter.
#[test]
fn runtime_functions_are_for_everyone() {
    let head = r#"
use std::sync::{Atomic, Ordering};
extern "C" u64 fn flint_thread_spawn(extern "C" void fn(*mut void) f, *mut void arg);
extern "C" void fn flint_thread_join(u64 handle);
extern "C" bool fn flint_thread_wait(*const u32 p, u32 expected, i64 ms);
extern "C" void fn flint_thread_wake(*const u32 p, bool all);
"#;
    expect(&format!("{head}{}", r#"
extern "C" void fn work(*mut void arg) {
    unsafe {
        p := (*mut u32)arg;
        while (atomicLoad(p, Ordering::SeqCst) == 0) { flint_thread_wait(p, 0, -1); }
        atomicAdd(p, 10, Ordering::SeqCst);
    }
}
void fn main() {
    mut u32[2] cells = [0, 0];
    unsafe {
        println("{0}", flint_thread_wait(&cells[1], 0, 20));
        println("{0}", flint_thread_wait(&cells[1], 5, -1));
        a := flint_thread_spawn(work, (*mut void)&mut cells[0]);
        b := flint_thread_spawn(work, (*mut void)&mut cells[0]);
        atomicStore(&mut cells[0], 1, Ordering::SeqCst);
        flint_thread_wake(&cells[0], true);
        flint_thread_join(a);
        flint_thread_join(b);
    }
    println("{0}", cells);
}
"#), "false\ntrue\n[21, 0]\n");
    // A panic that leaves the start function ends the program, whatever `main` does.
    for (out, err) in fails(&format!("{head}{}", r#"
extern "C" void fn work(*mut void arg) { panic("lost"); }
void fn main() {
    unsafe { flint_thread_spawn(work, (*mut void)8); }
    while (true) { }
}
"#)) {
        assert!(out.is_empty() && err.contains("panic: lost"), "{out}{err}");
    }
}

/// A native program would hang; the interpreter knows that nobody can end the waiting.
#[test]
fn the_interpreter_finds_a_deadlock() {
    let (ok, out, err) = run_mode(r#"
use std::sync::{Arc, Mutex};
use std::thread;
use std::time;
void fn main() {
    a := own Arc::new(own Mutex::new(1));
    b := own Arc::new(own Mutex::new(2));
    a2 := own a.copy();
    b2 := own b.copy();
    t := own thread::spawn(move void fn() => { x := own a2.lock().unwrap(); time::sleep(50); y := own b2.lock().unwrap(); });
    x := own b.lock().unwrap();
    time::sleep(50);
    y := own a.lock().unwrap();
    println("not here");
}
"#, true);
    assert!(!ok && out.is_empty() && err.contains("would wait forever (a deadlock)"), "{out}{err}");
}
