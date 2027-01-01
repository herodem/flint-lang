//! Flint – compiler front end and interpreter (v0.2).

mod assoc_consts;
mod ast;
mod checker;
mod capture_parts;
mod cfg;
mod cfg_attr;
mod cfg_query;
mod cimport;
mod complete;
mod const_args;
mod defs;
mod error;
mod fmt;
mod fmt_files;
mod format;
mod interp;
mod lexer;
mod modules;
mod native;
mod parser;
mod project;
mod prove;
mod rename;
mod repair;
mod report;
mod same_names;
mod solver;
mod tables;
mod testing;
mod trait_defaults;
mod types;
mod win_icon;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Stack for the interpreter thread; deep recursion in Flint needs a large Rust stack.
const INTERPRETER_STACK: usize = 256 * 1024 * 1024;

#[derive(Parser)]
#[command(name = "flint", version, about = "Flint programming language (v0.2)")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a program, compile it to a native executable (only changed
    /// modules, cache in `build/`) and run it; `--interp` runs it in the interpreter
    Run {
        /// The main file (default: `main` of `flint.toml` in this folder or above)
        file: Option<PathBuf>,
        /// Run the program in the interpreter instead of compiling it
        #[arg(long)]
        interp: bool,
        /// Folder where `use c "file.h"` looks for C headers
        #[arg(short = 'I', value_name = "DIR")]
        include: Vec<String>,
        /// Optimized native build (`build/release`)
        #[arg(long)]
        release: bool,
        /// Link a C library: `-l m` (libm), `-l foo` (libfoo.a / foo.lib)
        #[arg(short = 'l', value_name = "NAME")]
        lib: Vec<String>,
        /// Folder where `-l` looks for libraries
        #[arg(short = 'L', value_name = "DIR")]
        lib_dir: Vec<String>,
        /// Link this file too: a library (`.a`, `.lib`), an object (`.o`, `.obj`) or C source (`.c`)
        #[arg(long, value_name = "FILE")]
        link: Vec<String>,
        /// The program may not use the heap (`std::heap`), as on small embedded targets
        #[arg(long)]
        no_heap: bool,
        /// Print how many heap blocks were allocated and freed when the program
        /// ends (interpreter)
        #[arg(long)]
        heap_stats: bool,
        /// Simulate a small heap: at most this many bytes may be allocated at
        /// once (more = out of memory; interpreter)
        #[arg(long)]
        heap_limit: Option<u64>,
        /// Arguments of the program (`std::env::args`), after `--`
        #[arg(last = true, value_name = "ARGS")]
        args: Vec<std::ffi::OsString>,
    },
    /// Compile a program to a native executable (LLVM IR + clang); only
    /// changed modules are compiled again (cache in `build/`)
    Build {
        /// The main file (default: `main` of `flint.toml` in this folder or above)
        file: Option<PathBuf>,
        /// The executable to write (default: the file's name, `.exe` on Windows)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Folder where `use c "file.h"` looks for C headers
        #[arg(short = 'I', value_name = "DIR")]
        include: Vec<String>,
        /// Optimized build (`build/release`); without it a debug build (`build`), quicker to compile
        #[arg(long)]
        release: bool,
        /// Target triple for clang, e.g. `x86_64-pc-windows-msvc`, `aarch64-linux-gnu` (`build/<target>`)
        #[arg(long)]
        target: Option<String>,
        /// Link a C library: `-l m` (libm), `-l foo` (libfoo.a / foo.lib)
        #[arg(short = 'l', value_name = "NAME")]
        lib: Vec<String>,
        /// Folder where `-l` looks for libraries
        #[arg(short = 'L', value_name = "DIR")]
        lib_dir: Vec<String>,
        /// Link this file too: a library (`.a`, `.lib`), an object (`.o`, `.obj`) or C source (`.c`)
        #[arg(long, value_name = "FILE")]
        link: Vec<String>,
    },
    /// Run the functions marked `#[test]`: those of the main file and its modules, and of
    /// every file in `tests/` next to it
    Test {
        /// A file (`physics.fl`) whose tests run (default: the project), and parts of the
        /// names of the tests to run
        #[arg(value_name = "FILE | NAME")]
        what: Vec<String>,
        /// The names are whole, not parts of names
        #[arg(long)]
        exact: bool,
        /// Run only the tests with `#[ignore]`
        #[arg(long)]
        ignored: bool,
        /// Run also the tests with `#[ignore]`
        #[arg(long, conflicts_with = "ignored")]
        include_ignored: bool,
        /// Only write the names of the tests
        #[arg(long)]
        list: bool,
        /// Show what the tests print as they run
        #[arg(long)]
        no_capture: bool,
        /// How many tests run at once (default: the number of processors)
        #[arg(long, value_name = "N")]
        test_threads: Option<usize>,
        /// Run the tests in the interpreter instead of compiling them
        #[arg(long)]
        interp: bool,
        /// Optimized native build
        #[arg(long)]
        release: bool,
        /// Folder where `use c "file.h"` looks for C headers
        #[arg(short = 'I', value_name = "DIR")]
        include: Vec<String>,
        /// Link a C library: `-l m` (libm), `-l foo` (libfoo.a / foo.lib)
        #[arg(short = 'l', value_name = "NAME")]
        lib: Vec<String>,
        /// Folder where `-l` looks for libraries
        #[arg(short = 'L', value_name = "DIR")]
        lib_dir: Vec<String>,
        /// Link this file too: a library (`.a`, `.lib`), an object (`.o`, `.obj`) or C source (`.c`)
        #[arg(long, value_name = "FILE")]
        link: Vec<String>,
        /// The tests may not use the heap (`std::heap`)
        #[arg(long)]
        no_heap: bool,
    },
    /// Only check a program for errors (`-` reads the program from stdin)
    Check {
        file: PathBuf,
        /// The program may not use the heap (`std::heap`)
        #[arg(long)]
        no_heap: bool,
        /// Print the errors as JSON on stdout (for editors)
        #[arg(long)]
        json: bool,
        /// Folder where `use c "file.h"` looks for C headers
        #[arg(short = 'I', value_name = "DIR")]
        include: Vec<String>,
        /// Where the program read from stdin (`-`) is stored; its `use`
        /// declarations are found from there
        #[arg(long)]
        path: Option<PathBuf>,
        /// Also list the functions whose `req` / `ens` are believed without a proof
        /// (`#[proof(trusted)]`)
        #[arg(long, conflicts_with = "json")]
        trusted: bool,
    },
    /// Give source files one fixed look: spaces, indentation, line breaks (the program
    /// stays the same)
    Fmt {
        /// Files or folders (default: the project of `flint.toml` in this folder or
        /// above); `-` reads the text from stdin and writes the result to stdout
        #[arg(value_name = "FILE | FOLDER")]
        paths: Vec<PathBuf>,
        /// Change nothing, only list the files that would change (exit code 1 if there are any)
        #[arg(long)]
        check: bool,
        /// Where the text read from stdin (`-`) is stored
        #[arg(long)]
        path: Option<PathBuf>,
    },
    /// Where the name at a position is declared, as JSON (for editors: Go to
    /// Definition, hover); `-` reads the program from stdin
    Def {
        #[command(flatten)]
        at: Position,
    },
    /// All uses of the name at a position, as JSON (for editors: Find All References)
    Refs {
        #[command(flatten)]
        at: Position,
    },
    /// Gives the name at a position another one in the whole project: the changes, as JSON
    /// (for editors). Without `--to` only the name and its place, when it can be renamed
    Rename {
        #[command(flatten)]
        at: Position,
        /// The new name
        #[arg(long, value_name = "NAME")]
        to: Option<String>,
        /// Another file with changes that are not saved: the length of its text in bytes, a
        /// colon and its path. The text comes on stdin, before the program
        #[arg(long, value_name = "BYTES:PATH")]
        unsaved: Vec<String>,
    },
    /// The names that can be written at a position, as JSON (for editors: code completion);
    /// the file may be unfinished
    Complete {
        #[command(flatten)]
        at: Position,
    },
}

/// A position in a file, for `flint def`, `flint refs`, `flint rename` and `flint complete`.
#[derive(clap::Args)]
struct Position {
    file: PathBuf,
    /// Line, from 0
    #[arg(long)]
    line: usize,
    /// Column, from 0, in UTF-16 code units (as editors count)
    #[arg(long)]
    col: usize,
    /// Where the program read from stdin (`-`) is stored
    #[arg(long)]
    path: Option<PathBuf>,
    /// Folder where `use c "file.h"` looks for C headers
    #[arg(short = 'I', value_name = "DIR")]
    include: Vec<String>,
    /// The program may not use the heap (`std::heap`)
    #[arg(long)]
    no_heap: bool,
    /// Accepted for symmetry with `check --json`; the answer is always JSON
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut heap = interp::HeapOptions::default();
    let mut build_out: Option<(Option<PathBuf>, bool, Option<String>)> = None;
    let mut link: Vec<String> = Vec::new();
    let link_args = |lib: Vec<String>, dirs: Vec<String>, files: Vec<String>| -> Vec<String> {
        dirs.into_iter().map(|d| format!("-L{d}")).chain(files).chain(lib.into_iter().map(|l| format!("-l{l}"))).collect()
    };
    // `flint run` without `--interp`: compile and run natively (`Some(release)`).
    let mut program_args: Vec<std::ffi::OsString> = Vec::new();
    let mut native_run: Option<bool> = None;
    // `flint def` / `flint refs`: (line, column, whether references are wanted).
    let mut query: Option<(usize, usize, bool)> = None;
    // `flint complete`: line and column.
    let mut completing: Option<(usize, usize)> = None;
    // `flint rename`: line, column, the new name and the files that are not saved.
    let mut renaming: Option<(usize, usize, Option<String>, Vec<String>)> = None;
    let mut list_trusted = false;
    let mut testing: Option<testing::Options> = None;
    let mut test_interp = false;
    if let Ok(mut t) = modules::TESTS.lock() {
        *t = match &cli.command {
            Command::Test { .. } => modules::Tests::Run,
            Command::Run { .. } | Command::Build { .. } => modules::Tests::LeaveOut,
            _ => modules::Tests::Check,
        };
    }
    let (file, run, json, as_path, no_heap) = match cli.command {
        Command::Test { what, exact, ignored, include_ignored, list, no_capture, test_threads, interp, release, include, lib, lib_dir, link: files, no_heap } => {
            let (mut paths, filters): (Vec<String>, Vec<String>) = what.into_iter().partition(|w| w.ends_with(".fl"));
            if paths.len() > 1 {
                eprintln!("error: `flint test` takes one file; without a file it runs the tests of the whole project");
                return ExitCode::from(2);
            }
            let file = paths.pop().map(PathBuf::from);
            if file.is_none() {
                if let Some(code) = test_project() {
                    return code;
                }
            }
            set_includes(include);
            link = link_args(lib, lib_dir, files);
            native_run = Some(release);
            test_interp = interp;
            testing = Some(testing::Options { filters, exact, ignored, include_ignored, list, no_capture, threads: test_threads, only_in: None });
            (file, true, false, None, no_heap)
        }
        Command::Fmt { paths, check, path } => return fmt_files::run(&paths, check, path.as_deref()),
        Command::Def { at } => {
            set_includes(at.include);
            query = Some((at.line, at.col, false));
            (Some(at.file), false, true, at.path, at.no_heap)
        }
        Command::Complete { at } => {
            set_includes(at.include);
            completing = Some((at.line, at.col));
            (Some(at.file), false, true, at.path, at.no_heap)
        }
        Command::Rename { at, to, unsaved } => {
            set_includes(at.include);
            renaming = Some((at.line, at.col, to, unsaved));
            (Some(at.file), false, true, at.path, at.no_heap)
        }
        Command::Refs { at } => {
            set_includes(at.include);
            query = Some((at.line, at.col, true));
            (Some(at.file), false, true, at.path, at.no_heap)
        }
        Command::Build { file, output, include, release, target, lib, lib_dir, link: files } => {
            set_includes(include);
            link = link_args(lib, lib_dir, files);
            build_out = Some((output, release, target));
            (file, true, false, None, false)
        }
        Command::Run { file, interp, include, release, lib, lib_dir, link: files, no_heap, heap_stats, heap_limit, args } => {
            program_args = args;
            set_includes(include);
            link = link_args(lib, lib_dir, files);
            // The heap simulation and a program read from stdin need the interpreter.
            if !interp && !heap_stats && heap_limit.is_none() && file.as_ref().map_or(true, |f| f.as_os_str() != "-") {
                native_run = Some(release);
            }
            heap.stats = heap_stats;
            heap.limit = heap_limit;
            (file, true, false, None, no_heap)
        }
        Command::Check { file, json, include, path, no_heap, trusted } => {
            set_includes(include);
            list_trusted = trusted;
            (Some(file), false, json, path, no_heap)
        }
    };
    // `flint.toml`: the project's main file, C headers and libraries.
    let start = match (&as_path, &file) {
        (Some(p), _) => p.clone(),
        (None, Some(f)) if f.as_os_str() != "-" => f.clone(),
        _ => std::env::current_dir().unwrap_or_default(),
    };
    let config = match project::Config::find(&start) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let file = match (file, &config) {
        (Some(f), _) => f,
        (None, Some(c)) => c.main.clone(),
        (None, None) => {
            eprintln!("error: name the main file (`flint run main.fl`), or add a `{}` with `[project] main = \"main.fl\"`", project::FILE);
            return ExitCode::from(2);
        }
    };
    if let Some(c) = &config {
        if let Ok(mut f) = cimport::C_FLAGS.lock() {
            let mine = c.c_flags();
            let given = std::mem::take(&mut *f);
            *f = mine.into_iter().chain(given).collect();
        }
        link = c.link_args().into_iter().chain(link).collect();
        if let Ok(mut m) = modules::MODULE_MAP.lock() {
            *m = c.modules.iter().cloned().collect();
        }
        if let Some((_, _, target @ None)) = &mut build_out {
            *target = c.triple.clone();
        }
        if let Some((out @ None, ..)) = &mut build_out {
            if let Some(name) = &c.name {
                let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
                *out = Some(dir.join(if cfg!(windows) { format!("{name}.exe") } else { name.clone() }));
            }
        }
    }
    // What `cfg(...)` answers for: the target of the build; a program that is run is for this computer.
    let triple = match &build_out {
        Some((_, _, t)) => t.clone(),
        None if run => None,
        None => config.as_ref().and_then(|c| c.triple.clone()),
    };
    let from_flags = || config.as_ref().filter(|_| build_out.is_some() || !run)?.target_flags.iter().find_map(|f| f.strip_prefix("--target=").map(str::to_string));
    if let Ok(mut t) = cfg::TRIPLE.lock() {
        *t = triple.or_else(from_flags);
    }
    modules::NO_HEAP.store(no_heap, std::sync::atomic::Ordering::Relaxed);
    modules::HEAP_SIZES.store(heap.stats || heap.limit.is_some(), std::sync::atomic::Ordering::Relaxed);

    let from_stdin = file.as_os_str() == "-";
    let read = if from_stdin {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map(|_| s)
    } else {
        std::fs::read_to_string(&file)
    };
    let mut text = match read {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read `{}`: {e}", file.display());
            return ExitCode::from(2);
        }
    };
    // The file the text belongs to (for `use`).
    let real: PathBuf = match (&as_path, from_stdin) {
        (Some(p), _) => p.clone(),
        (None, true) => std::env::current_dir().unwrap_or_default().join("stdin.fl"),
        (None, false) => file.clone(),
    };
    if let Some((line, col, to, unsaved)) = renaming {
        let plain = |p: &Path| std::fs::canonicalize(p).map(project::plain_path).unwrap_or_else(|_| p.to_path_buf());
        let mut texts = Vec::new();
        for u in &unsaved {
            let part = u.split_once(':').and_then(|(n, p)| Some((n.parse::<usize>().ok().filter(|n| text.is_char_boundary(*n))?, p)));
            let Some((n, path)) = part else {
                eprintln!("error: `--unsaved {u}`: the length of a text on stdin and a path are expected (`120:src/a.fl`)");
                return ExitCode::from(2);
            };
            let rest = text.split_off(n);
            texts.push((plain(Path::new(path)), std::mem::replace(&mut text, rest)));
        }
        let file = plain(&real);
        cfg_query::look_at(&text, line, col);
        texts.push((file.clone(), text));
        let (root, main) = match &config {
            Some(c) => (c.main.parent().map(Path::to_path_buf).unwrap_or_default(), c.main.clone()),
            None => (modules::project_root(&file), modules::project_root(&file).join("main.fl")),
        };
        let world = rename::World { main: main.is_file().then(|| plain(&main)), root: plain(&root), std_dir: modules::find_std(), file, texts, known: Default::default() };
        println!("{}", world.answer(line, col, to.as_deref()));
        return ExitCode::SUCCESS;
    }
    // A file of `tests/` finds the modules of the project, not of its own folder.
    let tests_folder = if run && testing.is_none() { None } else { testing::tests_folder(&real, config.as_ref().and_then(|c| c.main.parent())) };
    let shown = if from_stdin && as_path.is_none() { "<stdin>".to_string() } else { real.display().to_string() };
    let std_dir = modules::find_std();
    let reader = |p: &Path| -> std::io::Result<String> {
        if p == real.as_path() || same_file(p, &real) {
            Ok(text.clone())
        } else {
            std::fs::read_to_string(p)
        }
    };

    // `check` of a file of a project (a folder with `main.fl`) checks the
    // whole program, so that the file is checked as the module it is.
    let load_program = || -> Loaded {
        let look_at_cursor = || {
            if let Some((line, col)) = completing {
                complete::start(&real, line, col);
            }
        };
        look_at_cursor();
        let mut regions_of_main = Vec::new();
        if !run {
            let (root, main_file) = match &config {
                Some(c) => (c.main.parent().map(Path::to_path_buf).unwrap_or_default(), c.main.clone()),
                None => {
                    let root = modules::project_root(&real);
                    let main_file = root.join("main.fl");
                    (root, main_file)
                }
            };
            if main_file.is_file() && !same_file(&main_file, &real) {
                if let Ok(main_src) = std::fs::read_to_string(&main_file) {
                    let (project, result) = modules::load(&main_file, &main_file.display().to_string(), main_src, &root, std_dir.clone(), &reader, true);
                    if let Some(focus) = project.files.iter().position(|f| f.path == real || same_file(&f.path, &real)) {
                        return Loaded { project, result, focus, regions_of_main };
                    }
                    regions_of_main = project.regions;
                }
            }
        }
        let root = match &tests_folder {
            Some((root, _)) => root.clone(),
            None => real.parent().map(Path::to_path_buf).unwrap_or_default(),
        };
        look_at_cursor();
        let (project, result) = modules::load(&real, &shown, text.clone(), &root, std_dir.clone(), &reader, !run);
        Loaded { project, result, focus: 0, regions_of_main }
    };

    if completing.is_some() || query.is_some() {
        let (line, col) = completing.or(query.map(|q| (q.0, q.1))).unwrap_or_default();
        cfg_query::look_at(&text, line, col);
        if let Some((_, _, true)) = query {
            println!("{}", cfg_query::references(&load_program, &real, line, col));
            return ExitCode::SUCCESS;
        }
        let Loaded { project, result, focus, .. } = cfg_query::load_with_file(&load_program);
        match query {
            Some(_) => println!("{}", answer_query(&project, result, focus, line, col)),
            None => println!("{}", result.map_or("[]".to_string(), |p| complete::answer(&project, &p))),
        }
        return ExitCode::SUCCESS;
    }
    let Loaded { project, result, focus, .. } = load_program();

    let compiled = compile(&project, result);
    // A program that asks `cfg(test)` is another one with its tests: both are checked.
    let other = if !run && cfg::ASKED_TEST.load(std::sync::atomic::Ordering::Relaxed) { check_without_tests(&load_program, json) } else { Found::default() };

    let report_all = |diags: &[error::Diag]| {
        if json {
            print_json(json_for(&project, focus, diags, "error"), &other.errors);
            return;
        }
        for d in diags {
            report_one(&project, d, "Error");
        }
        let mut count = diags.len();
        let seen = texts(&project, diags, focus, json, "Error");
        for e in other.errors.iter().filter(|e| !seen.contains(e)) {
            eprint!("{e}");
            count += 1;
        }
        eprintln!("{count} error(s) found");
    };

    let (program, info) = match compiled {
        Ok(c) => c,
        Err(diags) => {
            report_all(&diags);
            return ExitCode::from(1);
        }
    };
    if !other.errors.is_empty() {
        report_all(&[]);
        return ExitCode::from(1);
    }

    if !run && json {
        print_json(json_for(&project, focus, &info.warnings, "warning"), &other.warnings);
        return ExitCode::SUCCESS;
    }
    // (a file of `tests/` runs after the main file, which already told about the others)
    let only_own = testing.is_some() && tests_folder.is_some();
    for w in info.warnings.iter().filter(|w| !only_own || project.file_at(project.resolve(w).span.start) == focus) {
        report_one(&project, w, "Warning");
    }
    let seen = texts(&project, &info.warnings, focus, json, "Warning");
    other.warnings.iter().filter(|w| !seen.contains(w)).for_each(|w| eprint!("{w}"));
    if !run {
        println!("OK: no errors found in `{shown}`");
        if list_trusted {
            print_trusted(&project, &program);
        }
        return ExitCode::SUCCESS;
    }

    if let Some((output, release, target)) = build_out {
        let script = config.as_ref().and_then(|c| c.linker_script.clone());
        let flags = config.as_ref().map(|c| c.target_flags.clone()).unwrap_or_default();
        let no_console = config.as_ref().is_some_and(|c| c.no_console);
        let icon = config.as_ref().and_then(|c| c.icon.clone());
        return native_build(&project, &program, &info, &real, output, release, target, link, script, flags, no_console, icon);
    }
    if modules::NO_STD.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("error: a `#![noStd]` program runs on its chip, not here: build it with `flint build` and put it on the chip (e.g. `espflash flash`)");
        return ExitCode::from(1);
    }
    if let Some(mut options) = testing {
        options.only_in = tests_folder.map(|x| x.1);
        // (as with Cargo, the tests run in the folder of the project)
        let folder = config.as_ref().and_then(|c| c.main.parent()).filter(|_| inside_project(&config, &real)).map(Path::to_path_buf);
        return run_tests(&project, &program, &info, &real, native_run.filter(|_| !test_interp), link, &options, folder, heap);
    }
    if let Some(release) = native_run {
        if let Some(code) = run_native(&project, &program, &info, &real, release, link.clone(), &program_args) {
            return code;
        }
    }
    if let Ok(mut a) = interp::PROGRAM_ARGS.lock() {
        *a = std::iter::once(file.clone().into_os_string()).chain(program_args).collect();
    }

    let report = panic_report(&project);
    // (an error in another thread than the first one)
    let end = |d: &error::Diag, _| {
        report_one(&project, d, "Runtime error");
        std::process::exit(1);
    };
    let result = std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(INTERPRETER_STACK)
            .spawn_scoped(s, || interp::run(&program, &info, heap, interp::Host { report: &report, end: &end }))
            .expect("failed to start the interpreter thread")
            .join()
    });
    match result {
        // The OS keeps only the low 8 bits of the exit code (Unix); Windows would keep all 32,
        // but Rust's ExitCode can only carry a u8, so the code is truncated everywhere.
        Ok(Ok(code)) => ExitCode::from(code as u8),
        Ok(Err(d)) => {
            report_one(&project, &d, "Runtime error");
            ExitCode::from(1)
        }
        Err(_) => {
            eprintln!("internal error: the interpreter crashed");
            ExitCode::from(101)
        }
    }
}

/// A program that was read, with the file that is asked about.
struct Loaded {
    project: modules::Project,
    result: Result<ast::Program, Vec<error::Diag>>,
    focus: usize,
    /// When the program of the main file does not reach the file: its parts with `#[cfg(...)]`.
    regions_of_main: Vec<cfg_attr::Region>,
}

/// Checks a program that was read, proves it and computes its constants.
fn compile(project: &modules::Project, result: Result<ast::Program, Vec<error::Diag>>) -> Result<(ast::Program, checker::Info), Vec<error::Diag>> {
    let program = result?;
    let found = program.warnings.clone();
    let (program, mut info) = checker::check(program)?;
    info.warnings.splice(0..0, found);
    prove::run(&program, &mut info)?;

    // (The proofs follow whole variables, so only now.)
    let program = capture_parts::split(program, &mut info);

    // The values of constants, computed now: a value that has an error stops the compiler.
    let uses: Vec<_> = if program.consts.calls { native::const_uses(&program, project, &info).into_iter().collect() } else { Vec::new() };
    let errors = std::thread::scope(|s| {
        let compute = || interp::compute_consts(&program, &mut info, &uses);
        std::thread::Builder::new().stack_size(INTERPRETER_STACK).spawn_scoped(s, compute).expect("failed to start the interpreter thread").join()
    });
    match errors {
        Ok(errors) if !errors.is_empty() => Err(errors),
        _ => Ok((program, info)),
    }
}

/// Messages of a program as they are written (texts, or JSON objects).
#[derive(Default)]
struct Found {
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn texts(project: &modules::Project, diags: &[error::Diag], focus: usize, json: bool, kind: &str) -> Vec<String> {
    if json {
        return json_for(project, focus, diags, &kind.to_lowercase());
    }
    let text = |d| {
        let mut out = Vec::new();
        write_one(project, d, kind, &mut out);
        String::from_utf8_lossy(&out).to_string()
    };
    diags.iter().map(text).collect()
}

/// The messages of the program, and those of `other` that are not among them.
fn print_json(mut items: Vec<String>, other: &[String]) {
    for x in other {
        if !items.contains(x) {
            items.push(x.clone());
        }
    }
    println!("[{}]", items.join(","));
}

/// The messages of the program as it is without its tests (`flint run`, `flint build`).
fn check_without_tests(load: &(dyn Fn() -> Loaded + Sync), json: bool) -> Found {
    let set = |t| *modules::TESTS.lock().unwrap_or_else(|e| e.into_inner()) = t;
    set(modules::Tests::LeaveOut);
    // (A thread of its own: the checker keeps its tables of types per thread.)
    let found = on_thread(|| {
        let Loaded { project, result, focus, .. } = load();
        match compile(&project, result) {
            Ok((_, info)) => Found { errors: Vec::new(), warnings: texts(&project, &info.warnings, focus, json, "Warning") },
            Err(errors) => Found { errors: texts(&project, &errors, focus, json, "Error"), warnings: Vec::new() },
        }
    });
    set(modules::Tests::Check);
    found
}

/// Runs `f` on a thread with the stack that the compiler needs.
fn on_thread<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| std::thread::Builder::new().stack_size(INTERPRETER_STACK).spawn_scoped(s, f).expect("failed to start a thread").join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
}

/// `flint check --trusted`: the functions marked `#[proof(trusted)]`, with their contracts.
fn print_trusted(project: &modules::Project, program: &ast::Program) {
    let methods = program.impls.iter().flat_map(|i| i.methods.iter().map(move |m| (format!("{}::", i.target.0), &m.func)));
    let mut all: Vec<(String, &ast::Func)> = program.funcs.iter().map(|f| (String::new(), f)).chain(methods).filter(|(_, f)| f.trusted.is_some()).collect();
    all.sort_by_key(|(_, f)| f.name.1.start);
    println!("{} function(s) trusted without a proof", all.len());
    for (owner, f) in all {
        let list = |word: &str, texts: &[String]| if texts.is_empty() { String::new() } else { format!(" {word} {}", texts.join(", ")) };
        let kind = if f.c_abi { " (C)" } else { "" };
        println!("  {} {owner}{}{kind}{}{}", project.place(f.name.1.start), f.name.0, list("req", &f.contracts.req_text), list("ens", &f.contracts.ens_text));
    }
}

/// Folder for `.ll`, `.o` and the cache: `build` next to `main.fl`,
/// `build/<name>` for any other file (so that a folder of small programs,
/// like `examples`, does not compile them over each other), then
/// `/<target>` and `/release`.
fn build_dir(file: &Path, release: bool, target: Option<&str>) -> PathBuf {
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut b = dir.join("build");
    let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if stem != "main" {
        b.push(stem);
    }
    if let Some(t) = target {
        b.push(t);
    }
    if release {
        b.push("release");
    }
    b
}

/// `flint run`: compiles the program (like `flint build`, the executable
/// goes into the build folder) and runs it. `None` = the native compiler
/// cannot do it (clang or the linker missing or failing, a feature not
/// supported yet): a note was
/// printed and the interpreter runs the program instead.
fn run_native(project: &modules::Project, program: &ast::Program, info: &checker::Info, file: &Path, release: bool, link: Vec<String>, args: &[std::ffi::OsString]) -> Option<ExitCode> {
    let output = match native_exe(project, program, info, file, release, link, None) {
        Ok(o) => o,
        Err(code) => return code,
    };
    use std::io::Write;
    let _ = std::io::stdout().flush();
    match std::process::Command::new(&output).args(args).status() {
        Ok(st) => match st.code() {
            Some(c) => Some(ExitCode::from(c as u8)),
            None => {
                eprintln!("error: the program `{}` was stopped by the system ({st})", output.display());
                Some(ExitCode::from(101))
            }
        },
        Err(e) => {
            eprintln!("error: cannot start `{}`: {e}", output.display());
            Some(ExitCode::from(1))
        }
    }
}

/// `flint test` without a file: the main file of the project and every file of `tests/`,
/// each as a program of its own. `None` = there is no `tests/`, so nothing to divide.
fn test_project() -> Option<ExitCode> {
    let here = std::env::current_dir().unwrap_or_default();
    let config = project::Config::find(&here).ok()??;
    let root = config.main.parent()?.to_path_buf();
    let files = testing::test_files(&root);
    if files.is_empty() {
        return None;
    }
    let me = std::env::current_exe().ok()?;
    let mut code = 0;
    for f in std::iter::once(config.main.clone()).chain(files) {
        let shown = f.strip_prefix(&here).unwrap_or(&f).to_path_buf();
        println!("     Running {}", shown.display());
        let args = std::env::args_os().skip(1);
        match std::process::Command::new(&me).args(args).arg(&shown).status() {
            Ok(st) if st.success() => {}
            Ok(st) => code = st.code().unwrap_or(101),
            Err(e) => {
                eprintln!("error: cannot start `{}`: {e}", me.display());
                code = 1;
            }
        }
    }
    Some(ExitCode::from(code as u8))
}

/// Whether the file is below the folder of `flint.toml`.
fn inside_project(config: &Option<project::Config>, file: &Path) -> bool {
    let root = config.as_ref().and_then(|c| std::fs::canonicalize(c.main.parent()?).ok());
    matches!((root, std::fs::canonicalize(file)), (Some(r), Ok(f)) if f.starts_with(&r))
}

/// `flint test`: compiles the program with its tests and runs them (see testing.rs).
/// `release`: `None` = in the interpreter.
#[allow(clippy::too_many_arguments)]
fn run_tests(project: &modules::Project, program: &ast::Program, info: &checker::Info, file: &Path, release: Option<bool>, link: Vec<String>, options: &testing::Options, folder: Option<PathBuf>, heap: interp::HeapOptions) -> ExitCode {
    let (tests, left) = testing::select(program, project, options);
    let mut exe = None;
    if let Some(release) = release.filter(|_| testing::any_runs(&tests, options)) {
        let entries = tests.iter().map(|t| checker::test_exit(&t.name)).collect();
        match native_exe(project, program, info, file, release, link, Some(entries)) {
            Ok(o) => exe = Some(o),
            Err(Some(code)) => return code,
            Err(None) => {}
        }
    }
    let whole = |p: &Path| std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf());
    let ok = match exe.map(|e| whole(&e)) {
        Some(exe) => testing::run(project, &tests, left, options, &mut |list, threads, on| {
            let mut c = std::process::Command::new(&exe);
            if let Some(f) = &folder {
                c.current_dir(f);
            }
            testing::run_program(c, list, threads, options, on);
        }),
        None => {
            if let Ok(mut a) = interp::PROGRAM_ARGS.lock() {
                *a = vec![whole(file).into_os_string()];
            }
            if let Some(f) = &folder {
                let _ = std::env::set_current_dir(f);
            }
            testing::run(project, &tests, left, options, &mut |list, threads, on| interpret_tests(project, program, info, &tests, list, threads, options, heap, on))
        }
    };
    ExitCode::from(if ok { 0 } else { 1 })
}

/// Shows a panic of a program in the interpreter, or adds it to the captured text.
fn panic_report(project: &modules::Project) -> impl Fn(&error::Diag, Option<&mut Vec<u8>>) + Sync + '_ {
    move |d, text| match text {
        Some(t) => write_one(project, d, "Runtime error", t),
        None => report_one(project, d, "Runtime error"),
    }
}

/// Runs the tests of `list` in the interpreter, `threads` at once.
#[allow(clippy::too_many_arguments)]
fn interpret_tests(project: &modules::Project, program: &ast::Program, info: &checker::Info, tests: &[testing::Test], list: &[usize], threads: usize, options: &testing::Options, heap: interp::HeapOptions, on: &mut dyn FnMut(testing::Event)) {
    let names: Vec<String> = list.iter().map(|&i| checker::test_exit(&tests[i].name)).collect();
    interp::run_tests(program, info, heap, &names, threads, !options.no_capture, &panic_report(project), &mut |e| {
        on(match e {
            interp::TestEvent::Start(k) => testing::Event::Start(list[k]),
            interp::TestEvent::Done(k, r, text) => {
                let (code, panic) = match r {
                    Ok(c) => (c, None),
                    Err(d) => (1, Some(d.msg.trim_start_matches("panic: ").to_string())),
                };
                testing::Event::Done(list[k], testing::Done { panic, code, text: String::from_utf8_lossy(&text).to_string() })
            }
            interp::TestEvent::Lost(d, before) => {
                eprint!("{}", String::from_utf8_lossy(&before));
                report_one(project, &d, "Runtime error");
                testing::Event::Lost("the test program ended".to_string())
            }
        })
    });
}

/// Compiles the program into its build folder: the path of the executable. With `tests`
/// it calls one of these functions instead of `main` (in a build folder of its own).
/// `Err(None)`: a note was printed, use the interpreter; `Err(Some(code))`: errors were printed.
fn native_exe(project: &modules::Project, program: &ast::Program, info: &checker::Info, file: &Path, release: bool, link: Vec<String>, tests: Option<Vec<String>>) -> Result<PathBuf, Option<ExitCode>> {
    let clang = native::find_clang();
    if std::process::Command::new(&clang).arg("--version").output().is_err() {
        eprintln!("note: clang was not found, so the program runs in the interpreter (install LLVM, set FLINT_CLANG, or use `flint run --interp`)");
        return Err(None);
    }
    let build_dir = match &tests {
        // (`.tests` is not the name of a program)
        Some(_) => build_dir(file, false, None).join(if release { ".tests-release" } else { ".tests" }),
        None => build_dir(file, release, None),
    };
    let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "a".into());
    let output = build_dir.join(if cfg!(windows) { format!("{stem}.exe") } else { stem });
    let opts = native::Options { output: output.clone(), build_dir, clang, release, target: None, link, no_std: false, linker_script: None, target_flags: Vec::new(), no_console: false, icon: None, tests };
    match native::build(program, project, info, &opts) {
        Ok(_) => {}
        Err(native::Failure::Program(diags)) => {
            if diags.iter().all(|d| d.msg.contains("not yet supported by the native compiler")) {
                let d = &diags[0];
                let f = &project.files[project.file_at(d.span.start)];
                let at = d.span.start.saturating_sub(f.base).min(f.src.len());
                let line = f.src[..at].matches('\n').count() + 1;
                let name = f.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                eprintln!("note: {} ({name}:{line}), so the program runs in the interpreter", d.msg);
                return Err(None);
            }
            for d in &diags {
                report_one(project, d, "Error");
            }
            eprintln!("{} error(s) found", diags.len());
            return Err(Some(ExitCode::from(1)));
        }
        Err(native::Failure::Tool(msg)) => {
            eprintln!("note: the native build failed, so the program runs in the interpreter (`flint build` shows the error):\n{msg}");
            return Err(None);
        }
    }
    Ok(output)
}

/// `flint build`: compiles the checked program with clang.
#[allow(clippy::too_many_arguments)]
fn native_build(project: &modules::Project, program: &ast::Program, info: &checker::Info, file: &Path, output: Option<PathBuf>, release: bool, target: Option<String>, link: Vec<String>, linker_script: Option<PathBuf>, target_flags: Vec<String>, no_console: bool, icon: Option<PathBuf>) -> ExitCode {
    let no_std = modules::NO_STD.load(std::sync::atomic::Ordering::Relaxed);
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let windows = match &target {
        Some(t) => t.contains("windows"),
        None => cfg!(windows),
    };
    let output = output.unwrap_or_else(|| {
        let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "a".into());
        dir.join(if windows { format!("{stem}.exe") } else { stem })
    });
    // A program for a chip is an ELF file (what `espflash` and debuggers read).
    let output = if no_std && output.extension().is_none_or(|e| e == "exe") { output.with_extension("elf") } else { output };
    // Every program, target and profile keeps its own objects: `build`, `build/release`, `build/<target>/release`.
    let build_dir = build_dir(file, release, target.as_deref());
    let opts = native::Options {
        output: output.clone(),
        build_dir,
        clang: native::find_clang(),
        release,
        target,
        link,
        no_std,
        linker_script,
        target_flags,
        no_console,
        icon,
        tests: None,
    };
    match native::build(program, project, info, &opts) {
        Ok(r) => {
            let names = |v: &[String]| if v.is_empty() { "-".to_string() } else { v.join(", ") };
            println!("compiled: {}; up to date: {}", names(&r.compiled), names(&r.up_to_date));
            println!("OK: wrote `{}`", output.display());
            ExitCode::SUCCESS
        }
        Err(native::Failure::Program(diags)) => {
            for d in &diags {
                report_one(project, d, "Error");
            }
            eprintln!("{} error(s) found", diags.len());
            ExitCode::from(1)
        }
        Err(native::Failure::Tool(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

/// `-I DIR` for `use c "file.h"`.
fn set_includes(dirs: Vec<String>) {
    if let Ok(mut f) = cimport::C_FLAGS.lock() {
        f.extend(dirs.into_iter().map(|d| format!("-I{d}")));
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// A diagnostic with spans relative to the start of file `file` (notes in
/// other files are left out).
fn local(project: &modules::Project, file: usize, d: &error::Diag) -> error::Diag {
    let f = &project.files[file];
    let end = f.base + f.src.len();
    let fix = |s: &error::Span| s.start.saturating_sub(f.base).min(f.src.len())..s.end.saturating_sub(f.base).min(f.src.len());
    let mut out = d.clone();
    // (the mark in the name of a trait with a default type, see trait_defaults.rs)
    // (`quote { }` is a call of this function, see derive.rs)
    // (names of methods that a type has from several traits, see same_names.rs)
    let clean = |s: &str| same_names::plain(s).replace(types::TRAIT_MARK, "").replace("quoteParts(...)", "quote { ... }");
    out.msg = clean(&d.msg);
    out.label = d.label.as_deref().map(clean);
    out.help = d.help.as_deref().map(clean);
    out.span = fix(&d.span);
    out.notes = d
        .notes
        .iter()
        .filter(|(s, _)| s.start >= f.base && s.start <= end)
        .map(|(s, t)| (fix(s), clean(t)))
        .collect();
    out
}

fn report_one(project: &modules::Project, d: &error::Diag, kind: &str) {
    write_one(project, d, kind, &mut std::io::stderr());
}

fn write_one(project: &modules::Project, d: &error::Diag, kind: &str, out: &mut dyn std::io::Write) {
    let d = &project.resolve(d);
    let i = project.file_at(d.span.start);
    let f = &project.files[i];
    report::report(&f.name, &f.src, &local(project, i, d), kind, out);
}

/// The errors of file `focus` as JSON objects (for editors). An error in a file that
/// `focus` uses is shown at the `use` that leads to it.
fn json_for(project: &modules::Project, focus: usize, diags: &[error::Diag], severity: &str) -> Vec<String> {
    let reach = project.reachable(focus);
    let f = &project.files[focus];
    let mut out = Vec::new();
    for d in diags {
        let d = &project.resolve(d);
        let i = project.file_at(d.span.start);
        if i == focus {
            out.push(local(project, focus, d));
        } else if reach.contains(&i) && severity != "warning" {
            // (a warning is shown only in its own file: this one is fine)
            let link = project
                .links
                .iter()
                .find(|(from, _, to)| *from == focus && project.reachable(*to).contains(&i));
            let at = link.map(|l| l.1.clone()).unwrap_or(f.base..f.base);
            let other = &project.files[i];
            let line = other.src[..d.span.start.saturating_sub(other.base).min(other.src.len())].matches('\n').count() + 1;
            let mut e = d.clone();
            e.msg = format!("in `{}` (line {line}): {}", other.name, d.msg);
            e.span = at;
            e.notes.clear();
            out.push(local(project, focus, &e));
        }
    }
    report::to_json(&f.src, &out, severity)
}

/// `C:\a\target\release\..\..\std\heap.fl` → `C:\a\std\heap.fl` (without
/// asking the file system, which on Windows would add `\\?\`).
fn tidy_path(p: &Path) -> PathBuf {
    let p = if p.is_relative() {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    } else {
        p.to_path_buf()
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// `{"file": ..., "range": ...}` of a span of the project.
fn json_location(project: &modules::Project, span: &error::Span) -> String {
    let span = &project.resolve(&error::Diag::new(span.clone(), "")).span;
    let f = &project.files[project.file_at(span.start)];
    let local = span.start.saturating_sub(f.base).min(f.src.len())..span.end.saturating_sub(f.base).min(f.src.len());
    format!(
        "{{\"file\":{},\"range\":{}}}",
        report::json_str(&tidy_path(&f.path).display().to_string()),
        report::json_range(&f.src, &local)
    )
}

/// The byte offset (in the shared range of all files) of a line and a
/// UTF-16 column of file `focus`.
fn offset_of(project: &modules::Project, focus: usize, line: usize, col: usize) -> usize {
    let f = &project.files[focus];
    f.base + complete::offset(&f.src, line, col)
}

/// The answer of `flint def`: a location with hover text, or `null`. (`flint refs`: see
/// cfg_query.rs.)
fn answer_query(
    project: &modules::Project,
    result: Result<ast::Program, Vec<error::Diag>>,
    focus: usize,
    line: usize,
    col: usize,
) -> String {
    let offset = offset_of(project, focus, line, col);
    let program = result.ok();
    let found = program.as_ref().map(|p| {
        defs::start();
        let _ = checker::check(p.clone());
        defs::collect(p, project)
    });
    // `use physics;` / `use std::heap::{List}`: the module's file, or the item named.
    if let Some((_, _, target)) = project.links.iter().find(|(from, span, _)| *from == focus && span.start <= offset && offset <= span.end) {
        let f = &project.files[focus];
        let word = defs::word_at(&f.src, offset - f.base).unwrap_or_default();
        let t = &project.files[*target];
        let item = found.as_ref().and_then(|r| {
            r.pairs
                .iter()
                .find(|(u, d)| u == d && project.file_at(d.start) == *target && t.src.get(d.start - t.base..d.end - t.base) == Some(word.as_str()))
                .map(|p| p.1.clone())
        });
        let span = item.unwrap_or(t.base..t.base);
        let hover = format!("module `{}`\n\n*{}*", t.module, t.name.replace('\\', "/"));
        return format!("{{\"location\":{},\"hover\":{}}}", json_location(project, &span), report::json_str(&hover));
    }
    match found {
        Some(r) => match r.at(offset) {
            Some((_, def)) => {
                let hover = defs::hover_text(project, def, r.type_of(def));
                format!("{{\"location\":{},\"hover\":{}}}", json_location(project, def), report::json_str(&hover))
            }
            None => "null".to_string(),
        },
        None => match defs::find_by_text(project, focus, offset) {
            Some(def) => {
                let hover = defs::hover_text(project, &def, None);
                format!("{{\"location\":{},\"hover\":{}}}", json_location(project, &def), report::json_str(&hover))
            }
            None => "null".to_string(),
        },
    }
}
