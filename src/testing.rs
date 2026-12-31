//! `flint test`: runs the functions marked `#[test]`, with an output like `cargo test`.
//!
//! As in Rust, one program runs all tests, in several threads, and a panic ends only its
//! test. The program (`flint_test_main` in the C runtime) says on lines with a mark which
//! test starts and how it ended, with the text it printed; this file writes the report.
//! The interpreter has no threads: it runs the tests one after another.

use std::collections::BTreeSet;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::ast::{Program, TestAttr};
use crate::modules::Project;

/// Which tests run, and how (the options of `flint test`).
#[derive(Default)]
pub struct Options {
    /// Parts of names; a test runs when its name has one of them (none = all tests).
    pub filters: Vec<String>,
    pub exact: bool,
    pub ignored: bool,
    pub include_ignored: bool,
    pub list: bool,
    pub no_capture: bool,
    pub threads: Option<usize>,
    /// Only the tests of files in this folder (a file of `tests/` uses the modules of
    /// the project, whose own tests ran already).
    pub only_in: Option<PathBuf>,
}

pub struct Test {
    pub name: String,
    attr: TestAttr,
}

impl Test {
    fn skipped(&self, o: &Options) -> bool {
        self.attr.ignore.is_some() && !o.ignored && !o.include_ignored
    }
}

/// The tests the options ask for, and the number of those left out.
pub fn select(program: &Program, project: &Project, o: &Options) -> (Vec<Test>, usize) {
    let mut out = Vec::new();
    let mut left = 0;
    for f in &program.funcs {
        let Some(attr) = &f.test else { continue };
        if let Some(dir) = &o.only_in {
            if !project.files[project.file_at(f.name.1.start)].path.starts_with(dir) {
                continue;
            }
        }
        let name = &f.name.0;
        let named = o.filters.is_empty() || o.filters.iter().any(|x| if o.exact { name == x } else { name.contains(x.as_str()) });
        if named && (!o.ignored || attr.ignore.is_some()) {
            out.push(Test { name: name.clone(), attr: attr.clone() });
        } else {
            left += 1;
        }
    }
    // (in the order of Rust: by name)
    out.sort_by(|a, b| a.name.cmp(&b.name));
    (out, left)
}

/// Whether any of them has to run.
pub fn any_runs(tests: &[Test], o: &Options) -> bool {
    !o.list && tests.iter().any(|t| !t.skipped(o))
}

/// How a test ended: `code` is that of its program (1 for an `Err`).
pub struct Done {
    pub panic: Option<String>,
    pub code: i32,
    /// What it printed, with the messages of panics.
    pub text: String,
}

pub enum Event {
    Start(usize),
    Done(usize, Done),
    /// The program ended before all tests were done, and why.
    Lost(String),
}

/// Why the test failed (it may be empty); `None` = it passed.
fn failure(test: &Test, d: &Done) -> Option<String> {
    match (&test.attr.should_panic, &d.panic) {
        (None, None) => (d.code != 0).then(String::new),
        (None, Some(_)) => Some(String::new()),
        (Some(_), None) => Some("the test did not panic as expected".to_string()),
        (Some(Some(want)), Some(text)) if !text.contains(want.as_str()) => Some(format!("the panic does not contain the expected text\n  expected: {want}")),
        _ => None,
    }
}

/// The numbers as the test program takes them: `0-4,7`.
fn ranges(list: &[usize]) -> String {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &i in list {
        match out.last_mut() {
            Some((_, b)) if *b + 1 == i => *b = i,
            _ => out.push((i, i)),
        }
    }
    out.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(",")
}

/// Runs the native test program and hands on what it says.
pub fn run_program(mut cmd: Command, list: &[usize], threads: usize, o: &Options, on: &mut dyn FnMut(Event)) {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mark = format!("flint-test-{:x}-{time:x}", std::process::id());
    cmd.args([mark.as_str(), &threads.to_string(), if o.no_capture { "0" } else { "1" }, &ranges(list)]);
    let mut child = match cmd.stdout(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return on(Event::Lost(format!("the test program could not be started: {e}"))),
    };
    let mut from = child.stdout.take().expect("the output is piped");
    let mark = format!("\u{1}{mark} ").into_bytes();
    let (mut buf, mut part) = (Vec::new(), [0u8; 8192]);
    loop {
        let n = from.read(&mut part).unwrap_or(0);
        buf.extend_from_slice(&part[..n]);
        let used = take_events(&buf, &mark, on);
        buf.drain(..used);
        if n == 0 {
            break;
        }
    }
    show(&buf);
    match child.wait() {
        Ok(s) if s.success() => {}
        Ok(s) => on(Event::Lost(match s.code() {
            Some(c) => format!("the test program ended with exit code {c}"),
            None => format!("the test program was stopped by the system ({s})"),
        })),
        Err(e) => on(Event::Lost(e.to_string())),
    }
}

/// What a test writes past `print` (from C) or with `--no-capture`.
fn show(bytes: &[u8]) {
    let mut out = std::io::stdout();
    let _ = out.write_all(bytes).and_then(|()| out.flush());
}

/// Hands on the whole messages in `buf` and shows the text around them; how many bytes were used.
fn take_events(buf: &[u8], mark: &[u8], on: &mut dyn FnMut(Event)) -> usize {
    let mut at = 0;
    while at < buf.len() {
        let rest = &buf[at..];
        let Some(i) = rest.iter().position(|b| *b == mark[0]) else {
            show(rest);
            return buf.len();
        };
        show(&rest[..i]);
        at += i;
        let rest = &buf[at..];
        if rest.len() < mark.len() && mark.starts_with(rest) {
            break;
        }
        if !rest.starts_with(mark) {
            show(&rest[..1]);
            at += 1;
            continue;
        }
        let Some(end) = rest.iter().position(|b| *b == b'\n') else { break };
        let line = String::from_utf8_lossy(&rest[mark.len()..end]).to_string();
        let mut words = line.split(' ');
        let done = words.next() == Some("D");
        let n: Vec<i64> = words.filter_map(|w| w.parse().ok()).collect();
        match n[..] {
            [i] if !done => {
                at += end + 1;
                on(Event::Start(i as usize));
            }
            [i, bad, code, msg, text] if done => {
                let (a, b) = (end + 1 + msg as usize, end + 1 + (msg + text) as usize);
                if rest.len() < b {
                    break;
                }
                let read = |r: &[u8]| String::from_utf8_lossy(r).to_string();
                let panic = (bad != 0).then(|| read(&rest[end + 1..a]));
                at += b;
                on(Event::Done(i as usize, Done { panic, code: code as i32, text: read(&rest[a..b]) }));
            }
            _ => at += end + 1,
        }
    }
    at
}

/// The line of the program a native panic points to: `... (at game.fl:3:5)`.
fn source_line(project: &Project, text: &str) -> Option<String> {
    let at = &text[text.rfind("runtime error: ")?..];
    let at = at[at.find("(at ")? + 4..].lines().next()?;
    let at = &at[..at.rfind(')')?];
    let (rest, _) = at.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    let line: usize = line.parse().ok()?;
    let f = project.files.iter().find(|f| f.name == file || f.path.file_name().is_some_and(|n| n.to_string_lossy() == file))?;
    let text = f.src.lines().nth(line.checked_sub(1)?)?;
    Some(format!("  {line} | {}", text.trim()))
}

/// Runs the tests and writes the report; whether all of them passed. `start` runs those
/// with the given numbers, so many at once.
pub fn run(project: &Project, tests: &[Test], left: usize, o: &Options, start: &mut dyn FnMut(&[usize], usize, &mut dyn FnMut(Event))) -> bool {
    if o.list {
        for t in tests {
            println!("{}: test", t.name);
        }
        println!("\n{} test(s)", tests.len());
        return true;
    }
    let began = Instant::now();
    let color = std::io::stdout().is_terminal();
    let paint = |s: &str, code: u8| if color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() };
    println!("\nrunning {} test{}", tests.len(), if tests.len() == 1 { "" } else { "s" });
    let threads = o.threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get())).max(1);
    let shown = |t: &Test, word: String| {
        let how = if t.attr.should_panic.is_some() { " - should panic" } else { "" };
        println!("test {}{how} ... {word}", t.name);
        let _ = std::io::stdout().flush();
    };
    let mut ignored = 0;
    let mut list = Vec::new();
    for (i, t) in tests.iter().enumerate() {
        if t.skipped(o) {
            ignored += 1;
            let why = t.attr.ignore.clone().flatten().map(|w| format!(", {w}")).unwrap_or_default();
            shown(t, paint(&format!("ignored{why}"), 33));
        } else {
            list.push(i);
        }
    }
    let mut failures: Vec<(&Test, String, String)> = Vec::new();
    let mut passed = 0;
    let (mut running, mut waiting) = (BTreeSet::new(), list.iter().copied().collect::<BTreeSet<_>>());
    let mut lost = None;
    if !list.is_empty() {
        start(&list, threads, &mut |e| match e {
            Event::Start(i) => {
                waiting.remove(&i);
                running.insert(i);
            }
            Event::Done(i, d) => {
                running.remove(&i);
                let t = &tests[i];
                match failure(t, &d) {
                    None => {
                        passed += 1;
                        shown(t, paint("ok", 32));
                    }
                    Some(why) => {
                        shown(t, paint("FAILED", 31));
                        failures.push((t, d.text, why));
                    }
                }
            }
            Event::Lost(why) => lost = Some(why),
        });
    }
    // As in Rust, a crash (not a panic) or the end of the program ends all tests.
    if let Some(why) = &lost {
        for i in running {
            shown(&tests[i], paint("FAILED", 31));
            failures.push((&tests[i], String::new(), "it was running when the test program ended".to_string()));
        }
        eprintln!("error: {why}");
        if !waiting.is_empty() {
            eprintln!("{} test(s) did not run", waiting.len());
        }
    }
    if !failures.is_empty() {
        println!("\nfailures:");
        // (with `--no-capture` the text was shown already)
        for (t, text, why) in failures.iter().filter(|f| !f.1.is_empty() || !f.2.is_empty()) {
            println!("\n---- {} ----", t.name);
            print!("{text}{}", if text.is_empty() || text.ends_with('\n') { "" } else { "\n" });
            if let Some(line) = source_line(project, text) {
                println!("{line}");
            }
            if !why.is_empty() {
                println!("note: {why}");
            }
        }
        println!("\nfailures:");
        for (t, ..) in &failures {
            println!("    {}", t.name);
        }
    }
    let ok = failures.is_empty() && lost.is_none();
    println!(
        "\ntest result: {}. {passed} passed; {} failed; {ignored} ignored; {left} filtered out; finished in {:.2}s\n",
        if ok { paint("ok", 32) } else { paint("FAILED", 31) },
        failures.len(),
        began.elapsed().as_secs_f64()
    );
    ok
}

/// The files of `tests/` next to the main file: each is a program of its own that uses
/// the modules of the project (like `tests/` of Cargo).
pub fn test_files(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(root.join("tests"))
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "fl"))
        .collect();
    out.sort();
    out
}

/// `<project>/tests/game.fl`: the project folder and its `tests`.
pub fn tests_folder(file: &Path, project: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let dir = file.parent()?;
    let root = dir.parent()?;
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    let of_project = match project {
        Some(p) => crate::same_file(p, root),
        None => root.join("main.fl").is_file(),
    };
    (dir.file_name()? == "tests" && of_project).then(|| (root.to_path_buf(), dir.to_path_buf()))
}
