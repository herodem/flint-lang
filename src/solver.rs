//! The solver: the program that answers whether a condition follows from what is known,
//! cvc5 or Z3. It is a separate program, like `clang`: started only when there is
//! something to prove. Both speak the same language (SMT-LIB).
//! Only a clear `unsat` counts as a proof; anything else (`unknown`, a time limit, an
//! error, a crash) means "not proven".

use crate::tables::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

/// How much work the solver may do for one question. Counted in its own steps, so the
/// answer does not depend on how fast the computer is.
const Z3_STEPS: u64 = 30_000_000;
const CVC5_STEPS: u64 = 3_000_000;
/// Stands for [`Solver::settings`], which depend on the solver.
const RESET: &str = "(reset)";
/// A question that takes longer than this is given up (the steps end sooner, normally).
const SECONDS: u64 = 20;

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Proven,
    /// It does not hold: the asked values in one such case.
    No(Vec<Option<String>>),
    /// The solver did not find out.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Cvc5,
    Z3,
}

pub struct Solver {
    /// The program and what it is; `None` when there is none.
    program: Option<(String, Kind)>,
    /// Started with the first question.
    process: Option<(Child, ChildStdin, Receiver<String>)>,
    /// What was said before the process started.
    waiting: String,
    /// The process ended or did not understand something: nothing more is proven.
    broken: Option<String>,
    /// There is no solver, or it cannot be started.
    pub missing: bool,
    /// Names declared so far, by `push` level.
    names: Vec<HashSet<String>>,
}

/// Which solver a program is, by what it says about itself. `None`: it does not run.
fn kind_of(program: &str) -> Option<Kind> {
    let out = Command::new(program).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    if text.contains("cvc5") {
        Some(Kind::Cvc5)
    } else if text.contains("z3") {
        Some(Kind::Z3)
    } else {
        None
    }
}

/// `FLINT_SOLVER` (a path, or `cvc5` / `z3`); else cvc5, else Z3: next to the compiler,
/// where the system looks for programs, and where it is usually installed.
fn find() -> Option<(String, Kind)> {
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let places = |name: &str| {
        let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
        let mut all: Vec<String> = beside.iter().map(|d| d.join(&exe)).filter(|p| p.is_file()).map(|p| p.to_string_lossy().to_string()).collect();
        all.push(name.to_string());
        if cfg!(windows) {
            all.push(format!(r"C:\Program Files\{name}\bin\{exe}"));
        }
        all
    };
    let first = |names: Vec<String>| names.into_iter().find_map(|p| kind_of(&p).map(|k| (p, k)));
    match std::env::var("FLINT_SOLVER") {
        Ok(s) if s == "cvc5" || s == "z3" => first(places(&s)),
        Ok(s) if !s.is_empty() => first(vec![s]),
        _ => first(places("cvc5")).or_else(|| first(places("z3"))),
    }
}

impl Solver {
    pub fn new() -> Solver {
        Solver { program: None, process: None, waiting: String::new(), broken: None, missing: false, names: vec![HashSet::default()] }
    }

    fn start(&mut self) {
        self.program = find();
        let Some((program, kind)) = &self.program else {
            self.missing = true;
            self.broken = Some("there is no solver".to_string());
            return;
        };
        let steps = format!("--rlimit-per={CVC5_STEPS}");
        let time = format!("--tlimit-per={}", SECONDS * 1000);
        let args: &[&str] = match kind {
            Kind::Cvc5 => &["--lang=smt2", "--incremental", "--produce-models", "--arrays-exp", &steps, &time, "-"],
            Kind::Z3 => &["-in", "-smt2"],
        };
        let child = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let Ok(mut child) = child else {
            self.missing = true;
            self.broken = Some("the solver cannot be started".to_string());
            return;
        };
        let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        self.process = Some((child, input, rx));
    }

    /// What every function starts with.
    fn settings(&self) -> String {
        match self.program {
            Some((_, Kind::Z3)) => format!("(reset)\n(set-option :model.completion true)\n(set-option :timeout {})\n(set-option :rlimit {Z3_STEPS})", SECONDS * 1000),
            _ => "(reset)\n(set-logic ALL)".to_string(),
        }
    }

    fn write(&mut self, text: &str) {
        if let Some((_, input, _)) = &mut self.process {
            if input.write_all(text.as_bytes()).and_then(|_| input.flush()).is_err() {
                self.broken.get_or_insert("the solver ended".to_string());
            }
        }
    }

    pub fn say(&mut self, line: &str) {
        self.waiting.push_str(line);
        self.waiting.push('\n');
    }

    /// Forgets everything (before another function is proven).
    pub fn reset(&mut self) {
        self.waiting.clear();
        self.names = vec![HashSet::default()];
        self.say(RESET);
    }

    pub fn push(&mut self) {
        self.names.push(HashSet::default());
        self.say("(push)");
    }

    pub fn pop(&mut self) {
        self.names.pop();
        self.say("(pop)");
    }

    /// Declares `name` once: `decl` is the rest of `(declare-fun name ...)`.
    pub fn declare(&mut self, name: &str, decl: &str) {
        if self.once(name) {
            self.say(&format!("(declare-fun {name} {decl})"));
        }
    }

    /// Whether this was not said yet (in this `push` level or above).
    pub fn once(&mut self, what: &str) -> bool {
        if self.names.iter().any(|n| n.contains(what)) {
            return false;
        }
        self.names.last_mut().unwrap().insert(what.to_string())
    }

    fn line(&mut self) -> Option<String> {
        let (_, _, output) = self.process.as_ref()?;
        match output.recv_timeout(Duration::from_secs(SECONDS + 10)) {
            Ok(l) => Some(l),
            Err(_) => {
                self.broken.get_or_insert("the solver does not answer".to_string());
                None
            }
        }
    }

    /// Whether what was said has no solution. `values`: terms to show when it has one.
    pub fn check(&mut self, values: &[String]) -> Answer {
        if self.process.is_none() && self.broken.is_none() {
            self.start();
        }
        if self.broken.is_some() {
            return Answer::Unknown;
        }
        let text = std::mem::take(&mut self.waiting).replace(RESET, &self.settings()) + "(check-sat)\n";
        self.write(&text);
        loop {
            let Some(l) = self.line() else { return Answer::Unknown };
            match l.trim() {
                "unsat" => return Answer::Proven,
                "sat" => break,
                "unknown" | "timeout" => return Answer::Unknown,
                // Something was not understood, so what the solver knows is not what was meant.
                e if e.starts_with("(error") => {
                    self.broken = Some(e.to_string());
                    return Answer::Unknown;
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for v in values {
            self.write(&format!("(get-value ({v}))\n(echo \"end\")\n"));
            let mut text = String::new();
            loop {
                match self.line() {
                    Some(l) if l.trim().trim_matches('"') == "end" => break,
                    Some(l) => text.push_str(&l),
                    None => return Answer::Unknown,
                }
            }
            found.push(number(&text));
        }
        Answer::No(found)
    }

    /// What went wrong with the solver itself.
    pub fn problem(&self) -> Option<&str> {
        self.broken.as_deref()
    }
}

/// The number at the end of `((x 5))`, `((x (- 5)))`.
fn number(text: &str) -> Option<String> {
    let t = text.trim_end_matches([')', ' ']);
    let digits = t.rsplit([' ', '(']).next().filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))?;
    let before = t[..t.len() - digits.len()].trim_end();
    Some(if before.ends_with("(-") { format!("-{digits}") } else { digits.to_string() })
}

impl Drop for Solver {
    fn drop(&mut self) {
        if let Some((child, _, _)) = &mut self.process {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
