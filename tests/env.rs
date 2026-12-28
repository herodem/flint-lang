//! Tests of `std::env`, of the arguments after `flint run ... --`, and of `BufReader` and `BufWriter`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint run` on the program (`--interp`: in the interpreter) with the arguments after `--`.
/// Returns (success, stdout, stderr), without colors.
fn flint(src: &str, interp: bool, args: &[&str]) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_env_test_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint"));
    c.arg("run").args(interp.then_some("--interp")).arg(&path).current_dir(&dir);
    if !args.is_empty() {
        c.arg("--").args(args);
    }
    let out = c.env("FLINT_TEST_SET", "from outside").env_remove("FLINT_TEST_UNSET").output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = s.split('\u{1b}');
        let mut out = parts.next().unwrap_or("").to_string();
        parts.for_each(|p| out.push_str(p.split_once('m').map_or("", |x| x.1)));
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and as a native program; both must print `expected`.
fn both(src: &str, expected: &str) {
    for interp in [true, false] {
        let (ok, out, err) = flint(src, interp, &[]);
        assert!(ok, "program failed (interpreter: {interp}):\n{err}");
        assert_eq!(out, expected, "interpreter: {interp}\n{err}");
        assert!(interp || !err.contains("runs in the interpreter") || err.contains("clang was not found"), "not native:\n{err}");
    }
}

#[test]
fn buffered_reading_and_writing() {
    both(
        r##"
use std::io::{Read, Write, BufRead, BufReader, BufWriter, Error, ErrorKind};
use std::fs::File;
use std::fs;
use std::heap::List;
struct Mem { List<u8> data; usize at; usize step; }
impl Read for Mem { own Result<usize, Error> fn read(mut this, mut u8[] b) {
    mut usize n = 0; while (n < b.len && n < this.step && this.at < this.data.len()) { b[n] = this.data[this.at]; n += 1; this.at += 1; } return Ok(n); } }
struct Sink { i32 id; }
impl Write for Sink {
    own Result<usize, Error> fn write(mut this, u8[] b) { println("sink {0}: {1}", this.id, b.len); if (this.id == 2) { return Err(own Error::other("full")); } return Ok(b.len); }
    own Result<void, Error> fn flush(mut this) { println("flush"); return Ok(); } }
own Mem fn mem(string s, usize step) { return Mem { data = own List<u8>::of(s.bytes()), at = 0, step = step }; }
void fn main() {
    foreach (line in BufReader::new(own mem("ab\r\nčau\n\nlast", 3)).lines()) { println("[{0}]", line.unwrap()); }
    mut r := own BufReader::withCapacity(4, own mem("one\ntwo", 100));
    mut t := own String::new();
    println("{0}", r.readLine(mut t).unwrap()); println("{0}", r.readLine(mut t).unwrap()); println("{0} {1}", r.readLine(mut t).unwrap(), t);
    path := "flint_io_test.tmp";
    { mut out := own BufWriter::new(own File::create(path).unwrap());
      foreach (i in 0..<3000) { out.writeAll("row\n".bytes()).unwrap(); } out.writeAll("konec".bytes()).unwrap(); }
    mut n := 0; mut last := own String::new();
    foreach (line in BufReader::new(own File::open(path).unwrap()).lines()) { n += 1; last = own line.unwrap(); }
    println("{0} {1}", n, last); fs::removeFile(path).unwrap();
    { mut w := own BufWriter::withCapacity(4, own Sink { id = 1 }); w.writeAll("ab".bytes()).unwrap(); w.writeAll("cde".bytes()).unwrap(); w.writeAll("123456".bytes()).unwrap(); w.writeAll("z".bytes()).unwrap(); w.flush().unwrap(); w.writeAll("q".bytes()).unwrap(); println("end"); }
    { mut w := own BufWriter::new(own Sink { id = 2 }); w.writeAll("ab".bytes()).unwrap(); match (w.flush()) { Ok(_) => {} Err(e) => { println("{0}", e); } } println("{0}", w.buffer().len); }
}
"##,
        r##"[ab]
[čau]
[]
[last]
4
3
0 one
two
3001 konec
sink 1: 2
sink 1: 3
sink 1: 6
sink 1: 1
flush
end
sink 1: 1
sink 2: 2
full
2
sink 2: 2
"##,
    );
}

#[test]
fn arguments_after_two_dashes() {
    let src = r#"
use std::env;
void fn main() {
    println("{0}", env::args().sizeHint());
    foreach (a in env::args().skip(1)) { println("<{0}>", a); }
}
"#;
    let args = ["--host", "7777", "a b", "q\"u\\", "", "ěš", "c:\\dir\\"];
    for interp in [true, false] {
        let (ok, out, err) = flint(src, interp, &args);
        assert!(ok, "{err}");
        assert_eq!(out, "(8, Some(8))\n<--host>\n<7777>\n<a b>\n<q\"u\\>\n<>\n<ěš>\n<c:\\dir\\>\n", "interpreter: {interp}");
        let (_, out, _) = flint(src, interp, &[]);
        assert_eq!(out, "(1, Some(1))\n", "interpreter: {interp}");
    }
}

#[test]
fn environment_variables() {
    both(
        r#"
use std::env;
use std::env::VarError;
void fn main() {
    println("{0}", env::var("FLINT_TEST_SET").unwrap());
    match (env::var("FLINT_TEST_UNSET")) { Ok(v) => { println("{0}", v); } Err(e) => { println("{0}", e); } }
    unsafe { env::setVar("FLINT_TEST_UNSET", "žluť=1"); }
    foreach (kv in env::vars()) { if (kv.0 == "FLINT_TEST_UNSET") { println("{0} -> {1}", kv.0, kv.1); } }
    mut long := own String::new(); foreach (i in 0..<700) { long.append("x"); }
    unsafe { env::setVar("FLINT_TEST_UNSET", long); } println("{0}", env::var("FLINT_TEST_UNSET").unwrap().len());
    unsafe { env::setVar("FLINT_TEST_UNSET", ""); } println("[{0}]", env::var("FLINT_TEST_UNSET").unwrap());
    unsafe { env::removeVar("FLINT_TEST_UNSET"); env::removeVar("FLINT_TEST_UNSET"); }
    println("{0} {1} {2}", env::var("FLINT_TEST_UNSET").isErr(), env::var("").isErr(), env::var("a=b").isErr());
}
"#,
        "from outside\nenvironment variable not found\nFLINT_TEST_UNSET -> žluť=1\n700\n[]\ntrue true true\n",
    );
}

#[test]
fn a_wrong_name_of_a_variable_stops() {
    let src = "use std::env;\nvoid fn main() { unsafe { env::setVar(\"a=b\", \"x\"); } }\n";
    for interp in [true, false] {
        let (ok, _, err) = flint(src, interp, &[]);
        assert!(!ok && err.contains("cannot set the variable `a=b`") && err.contains("main.fl:2"), "{err}");
    }
}

#[test]
fn the_inner_writer_of_a_buf_writer() {
    both(
        r##"
use std::io::{Write, BufWriter, Error};
struct Sink { i32 id; bool bad; i32 got; }
impl Write for Sink {
    own Result<usize, Error> fn write(mut this, u8[] b) { if (this.bad) { return Err(own Error::other("full")); } this.got += (i32)b.len; return Ok(b.len); }
    own Result<void, Error> fn flush(mut this) { println("flush"); return Ok(); } }
impl Drop for Sink { void fn drop(mut this) { println("~sink {0} {1}", this.id, this.got); } }
own BufWriter<Sink> fn mk(i32 id, bool bad) { mut w := own BufWriter::new(own Sink { id = id, bad = bad, got = 0 }); w.writeAll("abc".bytes()).unwrap(); return w; }
void fn main() {
    match (mk(1, false).intoInner()) { Ok(s) => { println("inner {0} {1}", s.id, s.got); } Err(e) => { println("{0}", e); } }
    println("-");
    match (own mk(2, true).intoInner()) { Ok(s) => { println("no"); } Err(e) => {
        println("{0} {1}", e, e.error().kind());
        mut again := own e.intoInner(); println("waits {0}", again.buffer().len); g := again.getMut(); g.bad = false;
        match (own again.intoInner()) { Ok(s) => { println("now {0}", s.got); } Err(x) => { println("no"); } }
    } }
    println("-");
    match (mk(3, true).intoInner()) { Ok(s) => { } Err(e) => { x := own e.intoError(); println("{0}", x); } }
    println("end");
}
"##,
        r##"inner 1 3
~sink 1 3
-
full Other
waits 3
now 3
~sink 2 3
-
~sink 3 0
full
end
"##,
    );
}
