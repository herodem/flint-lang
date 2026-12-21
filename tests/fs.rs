//! Tests of `std::fs`, `std::io`, `std::path` and `std::time` (`Duration`, `SystemTime`).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_fs_test_{}_{n}.fl", std::process::id()));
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

/// A new empty folder for one test, written with `/` (also on Windows).
fn temp_dir(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("flint_fs_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d.to_string_lossy().replace('\\', "/")
}

#[test]
fn files_write_read_append_seek() {
    let dir = temp_dir("files");
    let out = run_both(&r#"
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{Error, Read, Write, Seek, SeekFrom};
use std::heap::String;

void fn main() {
    fs::createDirAll("DIR/a/b").unwrap();
    fs::write("DIR/a/hello.txt", "Ahoj světe\n").unwrap();
    println("{0}", fs::readToString("DIR/a/hello.txt").unwrap());
    s := own String::from("from String\n");
    fs::write("DIR/s.txt", s).unwrap();
    u8[3] arr = [65, 66, 10];
    fs::write("DIR/b.bin", arr).unwrap();
    println("{0}", fs::read("DIR/b.bin").unwrap());
    mut f := own File::options().append(true).open("DIR/s.txt").unwrap();
    f.writeAll("second\n".bytes()).unwrap();
    m := f.metadata().unwrap();
    println("{0} {1} {2}", m.len(), m.isFile(), m.isDir());
    mut g := own File::open("DIR/s.txt").unwrap();
    println("{0}", g.seek(SeekFrom::Start(5)).unwrap());
    mut u8[6] buf = [0; 6];
    g.readExact(mut buf).unwrap();
    println("{0}", buf);
    println("{0}", fs::copy("DIR/s.txt", "DIR/a/b/c.txt").unwrap());
    fs::rename("DIR/b.bin", "DIR/a/b2.bin").unwrap();
    println("{0}", fs::exists("DIR/b.bin").unwrap());
    println("{0}", fs::exists("DIR/a/b2.bin").unwrap());
    mut h := own OpenOptions::new().read(true).write(true).create(true).truncate(true).open("DIR/x.txt").unwrap();
    h.writeAll("abcdef".bytes()).unwrap();
    h.rewind().unwrap();
    mut t := own String::new();
    h.readToString(mut t).unwrap();
    println("{0}", t);
    println("{0}", h.streamPosition().unwrap());
    h.setLen(3).unwrap();
    println("{0}", fs::readToString("DIR/x.txt").unwrap());
    println("{0}", fs::metadata("DIR/x.txt").unwrap().modified().unwrap().elapsed().unwrap().asSecs() < 60);
    fs::removeDirAll("DIR").unwrap();
    println("{0}", fs::exists("DIR").unwrap());
}
"#.replace("DIR", &dir));
    assert_eq!(out, "Ahoj světe\n\n[65, 66, 10]\n19 true false\n5\n[83, 116, 114, 105, 110, 103]\n19\nfalse\ntrue\nabcdef\n6\nabc\ntrue\nfalse\n");
}

#[test]
fn errors_have_kinds() {
    let dir = temp_dir("errors");
    let out = run_both(&r#"
use std::fs;
use std::fs::File;
use std::io::{Error, ErrorKind};

void fn main() {
    fs::createDir("DIR").unwrap();
    match (fs::readToString("DIR/nope.txt")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); println("{0}", e.rawOsError().isSome()); } }
    match (fs::createDir("DIR")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); } }
    fs::write("DIR/f", "x").unwrap();
    match (fs::removeDir("DIR")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); } }
    match (File::createNew("DIR/f")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); } }
    match (File::options().open("DIR/f")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); println("{0}", e); } }
    match (fs::removeFile("")) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); } }
    println("{0}", Error::from(ErrorKind::UnexpectedEof));
    fs::removeDirAll("DIR").unwrap();
}
"#.replace("DIR", &dir));
    assert_eq!(out, "NotFound\ntrue\nAlreadyExists\nDirectoryNotEmpty\nAlreadyExists\nInvalidInput\ninvalid input parameter\nNotFound\nunexpected end of file\n");
}

#[test]
fn read_dir_iterates() {
    let dir = temp_dir("readdir");
    let out = run_both(&r#"
use std::fs;
use std::heap::{List, String};

void fn main() {
    fs::createDirAll("DIR/sub").unwrap();
    fs::write("DIR/a.txt", "1").unwrap();
    fs::write("DIR/b.txt", "22").unwrap();
    mut usize files = 0;
    mut usize dirs = 0;
    mut u64 size = 0;
    foreach (item in fs::readDir("DIR").unwrap()) {
        entry := own item.unwrap();
        if (entry.fileType().isDir()) {
            dirs += 1;
            println("{0}", entry.fileName());
        } else {
            files += 1;
            size += entry.metadata().unwrap().len();
        }
    }
    println("{0} {1} {2}", files, dirs, size);
    fs::removeDirAll("DIR").unwrap();
}
"#.replace("DIR", &dir));
    assert_eq!(out, "sub\n2 1 3\n");
}

#[test]
fn own_reader_gets_default_methods() {
    let out = run_both(
        r#"
use std::io::{Error, ErrorKind, Read};
use std::heap::String;

struct Mem { u8[4] data; usize pos; }

impl Read for Mem {
    own Result<usize, Error> fn read(mut this, mut u8[] buf) {
        mut usize n = 0;
        while (n < buf.len && this.pos < 4) {
            buf[n] = this.data[this.pos];
            n += 1;
            this.pos += 1;
        }
        return Ok(n);
    }
}

void fn main() {
    mut m := own Mem { data = [104, 105, 33, 10], pos = 0 };
    mut s := own String::new();
    println("{0}", m.readToString(mut s).unwrap());
    println("{0}", s);
    mut bad := own Mem { data = [104, 255, 33, 10], pos = 0 };
    match (bad.readToString(mut s)) { Ok(_) => { } Err(e) => { println("{0}", e.kind()); } }
    mut short := own Mem { data = [1, 2, 3, 4], pos = 2 };
    mut u8[3] b = [0; 3];
    match (short.readExact(mut b)) { Ok(_) => { } Err(e) => { println("{0}", e.kind() == ErrorKind::UnexpectedEof); } }
}
"#,
    );
    assert_eq!(out, "4\nhi!\n\nInvalidData\ntrue\n");
}

#[test]
fn errors_with_own_text() {
    let out = run_both(
        r#"
use std::io::{Error, ErrorKind};
use std::heap::String;

own Result<i32, Error> fn parse(string s) {
    if (s.len() == 0) { return Err(own Error::new(ErrorKind::InvalidData, "empty input")); }
    return Ok(1);
}

void fn main() {
    e := own Error::other(own String::from("custom"));
    println("{0} {1} {2}", e, e.kind(), e.message());
    match (parse("")) { Ok(v) => { println("{0}", v); } Err(x) => { println("{0} / {1} / {2}", x, x.kind(), x.rawOsError()); } }
    println("{0}", Error::from(ErrorKind::NotFound).message());
}
"#,
    );
    assert_eq!(out, "custom Other Some(custom)\nempty input / InvalidData / None\nNone\n");
}

#[test]
fn paths() {
    let out = run_both(
        r#"
use std::path::{Path, PathBuf};

void fn main() {
    p := Path::new("docs/report.tar.gz");
    println("{0}", p.fileName());
    println("{0}", p.extension());
    println("{0}", p.fileStem());
    println("{0}", p.parent());
    println("{0}", Path::new("/").parent());
    mut b := own p.withExtension("md");
    println("{0}", b);
    b.push("x");
    println("{0}", b);
    println("{0}", b.pop());
    b.setFileName("y.txt");
    println("{0}", b);
    println("{0}", Path::new("a").join("/abs"));
    println("{0}", Path::new("/x").isAbsolute());
    println("{0}", Path::new("x").isAbsolute());
    println("{0}", Path::new("a/b.txt/").withExtension("md"));
    println("{0}", Path::new("a/b.txt").withExtension(""));
}
"#,
    );
    // Like Rust: the extension changes in the text as written; `push` adds the
    // separator of the system, and on Windows `/x` has no drive, so it is not absolute.
    let expected = if cfg!(windows) {
        "Some(report.tar.gz)\nSome(gz)\nSome(report.tar)\nSome(docs)\nNone\ndocs/report.tar.md\ndocs/report.tar.md\\x\ntrue\ndocs\\y.txt\n/abs\nfalse\nfalse\na/b.md\na/b\n"
    } else {
        "Some(report.tar.gz)\nSome(gz)\nSome(report.tar)\nSome(docs)\nNone\ndocs/report.tar.md\ndocs/report.tar.md/x\ntrue\ndocs/y.txt\n/abs\ntrue\nfalse\na/b.md\na/b\n"
    };
    assert_eq!(out, expected);
}

#[test]
fn durations_and_system_time() {
    let out = run_both(
        r#"
use std::time::{Duration, SystemTime, UNIX_EPOCH};

void fn main() {
    d := Duration::fromMillis(1500);
    println("{0}", d);
    println("{0}", d.asSecs());
    println("{0}", d.subsecMillis());
    println("{0}", d + Duration::fromSecs(2));
    println("{0}", Duration::fromSecs(1).checkedSub(d).isNone());
    println("{0}", Duration::fromSecs(1) < d);
    now := SystemTime::now();
    println("{0}", now.durationSince(UNIX_EPOCH).unwrap().asSecs() > 1700000000);
    println("{0}", UNIX_EPOCH.durationSince(now).isErr());
    later := now + Duration::fromSecs(10);
    println("{0}", later.durationSince(now).unwrap());
}
"#,
    );
    assert_eq!(out, "1.5s\n1\n500\n3.5s\ntrue\ntrue\ntrue\ntrue\n10s\n");
}

#[test]
fn fs_needs_the_heap() {
    let (ok, _, err) = flint("check --no-heap", "use std::fs;\nvoid fn main() { }\n");
    assert!(!ok);
    assert!(err.contains("--no-heap"), "{err}");
}
