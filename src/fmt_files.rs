//! The command `flint fmt`: which files it formats (the look itself is in fmt.rs).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::error::Diag;
use crate::{fmt, modules, project, report};

enum Outcome {
    Same,
    /// The new text.
    Changed(String),
    /// The file was left as it is; what was wrong is printed.
    Failed,
}

/// Exit codes: 0 = done, 1 = `--check` found files that would change, or a file has
/// mistakes, 2 = a file cannot be read or written.
pub fn run(paths: &[PathBuf], check: bool, stored: Option<&Path>) -> ExitCode {
    if paths.iter().any(|p| p.as_os_str() == "-") {
        if paths.len() > 1 {
            eprintln!("error: `flint fmt -` formats the text from stdin; name no files with it");
            return ExitCode::from(2);
        }
        return from_stdin(check, stored);
    }
    let files = match files(paths) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let here = std::env::current_dir().ok().and_then(|d| std::fs::canonicalize(d).ok()).map(project::plain_path).unwrap_or_default();
    let (mut changed, mut failed, mut broken) = (0, false, false);
    for f in &files {
        let shown = f.strip_prefix(&here).unwrap_or(f).display().to_string();
        let src = match std::fs::read_to_string(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: cannot read `{shown}`: {e}");
                broken = true;
                continue;
            }
        };
        match format(f, &shown, &src) {
            Outcome::Same => {}
            Outcome::Changed(_) if check => {
                println!("not formatted: {shown}");
                changed += 1;
            }
            Outcome::Changed(new) => match std::fs::write(f, new) {
                Ok(()) => {
                    println!("formatted: {shown}");
                    changed += 1;
                }
                Err(e) => {
                    eprintln!("error: cannot write `{shown}`: {e}");
                    broken = true;
                }
            },
            Outcome::Failed => failed = true,
        }
    }
    let what = if check { "would change" } else { "changed" };
    println!("{changed} of {} file(s) {what}", files.len());
    match () {
        _ if broken => ExitCode::from(2),
        _ if failed || (check && changed > 0) => ExitCode::from(1),
        _ => ExitCode::SUCCESS,
    }
}

fn from_stdin(check: bool, stored: Option<&Path>) -> ExitCode {
    let mut src = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut src) {
        eprintln!("error: cannot read the text from stdin: {e}");
        return ExitCode::from(2);
    }
    let file = stored.map(Path::to_path_buf).unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("stdin.fl"));
    let shown = stored.map_or("<stdin>".to_string(), |p| p.display().to_string());
    let text = match format(&file, &shown, &src) {
        Outcome::Failed => return ExitCode::from(1),
        Outcome::Changed(_) if check => {
            println!("not formatted: {shown}");
            return ExitCode::from(1);
        }
        Outcome::Same if check => return ExitCode::SUCCESS,
        Outcome::Same => src,
        Outcome::Changed(new) => new,
    };
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}

fn format(file: &Path, shown: &str, src: &str) -> Outcome {
    let errors = |diags: &[Diag]| {
        for d in diags {
            report::report(shown, src, d, "Error", &mut std::io::stderr());
        }
        eprintln!("`{shown}` has mistakes, so it was not formatted");
        Outcome::Failed
    };
    let new = match fmt::format(src) {
        Ok(new) => new,
        Err(fmt::Failure::Source(diags)) => return errors(&diags),
        Err(fmt::Failure::Changed) => {
            eprintln!("internal error: `{shown}` was not formatted, because the result would not be the same program (a mistake of `flint fmt`, please report it)");
            return Outcome::Failed;
        }
    };
    if new == src {
        return Outcome::Same;
    }
    // The look of a file with a mistake would only be a guess.
    let root = match project::Config::find(file) {
        Ok(Some(c)) => c.main.parent().map(Path::to_path_buf).unwrap_or(c.dir),
        _ => modules::project_root(file),
    };
    let diags = modules::syntax_errors(file, src, &root);
    if diags.is_empty() { Outcome::Changed(new) } else { errors(&diags) }
}

/// The files to format: those named, and all `.fl` files of the folders.
fn files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if paths.is_empty() {
        match project::Config::find(Path::new("."))? {
            Some(c) => walk(&c.dir, &mut out)?,
            None => return Err(format!("there is no `{}` in this folder or above it: name the files or folders to format (`flint fmt main.fl`, `flint fmt .`)", project::FILE)),
        }
    }
    for p in paths {
        let full = std::fs::canonicalize(p).map(project::plain_path).map_err(|e| format!("cannot open `{}`: {e}", p.display()))?;
        if full.is_dir() { walk(&full, &mut out)? } else { out.push(full) }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Without `build`, `target`, hidden folders, links and other projects (folders with their
/// own `flint.toml`).
pub fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot open `{}`: {e}", dir.display()))?;
    for e in entries.flatten() {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().to_string());
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if !name.starts_with('.') && name != "build" && name != "target" && !path.join(project::FILE).is_file() {
                walk(&path, out)?;
            }
        } else if kind.is_file() && path.extension().is_some_and(|x| x == "fl") {
            out.push(path);
        }
    }
    Ok(())
}
