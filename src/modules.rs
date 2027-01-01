//! Modules: a program made of several files.
//!
//! Every file is a module. `use physics;` loads `physics.fl` next to the main
//! file, `use game::physics;` loads `game/physics.fl`, and `use std::math;` loads
//! `math.fl` from the standard library folder `std/`. Everything is private to
//! its file unless it is marked `pub`.
//!
//! The modules are merged into one `Program` for the checker and the
//! interpreter: the items of a module get its name in front (`physics.Body`,
//! `std::math::max`), and every use of a name is replaced by the full name. All
//! files share one range of byte offsets (each file starts at its own `base`),
//! so every span tells which file it belongs to.

use std::collections::BTreeMap;
use crate::tables::{HashMap, HashSet};
use std::rc::Rc;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::complete;
use crate::error::Diag;
use crate::lexer::{self, Token};
use crate::parser::{self, ExtraNames};

#[path = "auto_use.rs"]
pub mod auto_use;
#[path = "derive.rs"]
mod derive;
#[path = "unused_use.rs"]
pub mod unused_use;
use unused_use::{OpenUses, Written};

/// One file of the program.
pub struct SourceFile {
    /// Name for messages: as given for the main file, otherwise relative to
    /// the project folder (`game/physics.fl`) or `std/math.fl`.
    pub name: String,
    pub path: PathBuf,
    /// `""` for the main file, `physics`, `game::physics`, `std::math`.
    pub module: String,
    pub src: String,
    /// Offset of the file's first byte in the shared range of all files.
    pub base: usize,
    /// Code made by a `#[derive(...)]`: where it comes from.
    pub origin: Option<derive::Origin>,
}

/// All files of a program and the `use` declarations that connect them.
pub struct Project {
    pub files: Vec<SourceFile>,
    /// (file with the `use`, span of the `use` declaration, file it loads)
    pub links: Vec<(usize, Span, usize)>,
    /// The items named in `use` (`use physics::{Body as B};`: both `Body` and `B`), with their
    /// full names.
    pub names: Vec<(Span, String)>,
    /// The parts with `#[cfg(...)]`.
    pub regions: Vec<crate::cfg_attr::Region>,
}

impl Project {
    /// The text of a span.
    pub fn text(&self, s: &Span) -> Option<&str> {
        let f = &self.files[self.file_at(s.start)];
        f.src.get(s.start.checked_sub(f.base)?..s.end.checked_sub(f.base)?)
    }

    /// The file a (shared) byte offset belongs to.
    pub fn file_at(&self, offset: usize) -> usize {
        self.files.iter().enumerate().filter(|(_, f)| f.base <= offset).max_by_key(|(_, f)| f.base).map_or(0, |(i, _)| i)
    }

    /// `file:line:column` of an offset.
    pub fn place(&self, offset: usize) -> String {
        let offset = self.origin_at(offset).map_or(offset, |o| o.offset(offset));
        let f = &self.files[self.file_at(offset)];
        let off = offset.saturating_sub(f.base).min(f.src.len());
        let before = &f.src[..off];
        let line = before.matches('\n').count() + 1;
        let col = before.rfind('\n').map(|p| before[p + 1..].chars().count()).unwrap_or(before.chars().count()) + 1;
        format!("{}:{line}:{col}", f.name)
    }

    /// Files reached from `file` through `use` (also `file` itself).
    pub fn reachable(&self, file: usize) -> HashSet<usize> {
        let mut seen = HashSet::from_iter([file]);
        let mut todo = vec![file];
        while let Some(f) = todo.pop() {
            for (from, _, to) in &self.links {
                if *from == f && seen.insert(*to) {
                    todo.push(*to);
                }
            }
        }
        seen
    }
}

/// Where the standard library is: `FLINT_STD`, or a folder `std` next to the
/// `flint` program or in one of the folders above it (so that a compiler built
/// in `target/debug` finds the `std` of its project).
/// `#![noStd]` at the start of the main file: no standard library beyond `std::core`
/// (no C runtime, no heap, no `print`), like Rust's `#![no_std]`.
pub static NO_STD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `#![noMain]`: nothing calls `main`; the program's own entry point is exported (Rust's `#![no_main]`).
pub static NO_MAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What happens to `#[test]` functions: left out of the program (`run`, `build`), only
/// checked (`check`, the editor), or what the program is for (`flint test`).
#[derive(Clone, Copy, PartialEq)]
pub enum Tests {
    LeaveOut,
    Check,
    Run,
}
pub static TESTS: std::sync::Mutex<Tests> = std::sync::Mutex::new(Tests::LeaveOut);

pub fn tests() -> Tests {
    TESTS.lock().map_or(Tests::LeaveOut, |t| *t)
}

/// `[modules]` of flint.toml: a module name that stands for a file (`board` →
/// `boards/esp32.fl`), like renaming a dependency in Cargo.toml.
pub static MODULE_MAP: std::sync::Mutex<std::collections::BTreeMap<String, PathBuf>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `--no-heap`: the program may not use `std::heap` (for targets without a heap).
pub static NO_HEAP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--heap-limit`, `--heap-stats`: the interpreter needs the sizes of types.
pub static HEAP_SIZES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn find_std() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FLINT_STD") {
        let p = PathBuf::from(p);
        if p.is_dir() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent();
    for _ in 0..5 {
        let d = dir?;
        let std = d.join("std");
        if std.join("math.fl").is_file() {
            return Some(std);
        }
        dir = d.parent();
    }
    None
}

/// The project folder of a file: the nearest folder (the file's own or one
/// above it) that has a `main.fl`, otherwise the file's own folder.
pub fn project_root(file: &Path) -> PathBuf {
    let own = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut dir = Some(own.as_path());
    while let Some(d) = dir {
        if d.join("main.fl").is_file() {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    own
}

/// `use a.b.c;`, `use a.b.{x, y as z};`, `use a.b as c;`
struct UseDecl {
    path: Vec<Spanned<String>>,
    items: Option<Vec<(Spanned<String>, Option<Spanned<String>>)>>,
    alias: Option<Spanned<String>>,
    span: Span,
    /// `use c "zlib.h";` – the header to import (its module is made by `cimport`).
    c_header: Option<Spanned<String>>,
    /// `pub use ...;`: the names are also items of this module for other files.
    is_pub: bool,
    /// `use std::core::*;`: every `pub` name of the module.
    glob: bool,
}

/// What kind of item a name is (for messages).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Func,
    Struct,
    Enum,
    Trait,
    Alias,
    Global,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Func => "function",
            Kind::Struct => "struct",
            Kind::Enum => "enum",
            Kind::Trait => "trait",
            Kind::Alias => "type",
            Kind::Global => "global variable",
        }
    }
}

struct ItemInfo {
    module: String,
    is_pub: bool,
    kind: Kind,
}

struct Module {
    file: usize,
    tokens: Vec<(Token, Span)>,
    uses: Vec<UseDecl>,
    /// `physics` → module `physics`, `m` → `std.math` (with the span of the name in `use`).
    aliases: HashMap<String, (String, Span)>,
    /// `List` → `std.collections.List` (with the span of the name in `use`).
    imports: HashMap<String, (String, Span)>,
    deps: Vec<usize>,
    program: Option<Program>,
    /// `use std::core::*;` (also the prelude): the modules whose `pub` names are all visible.
    globs: Vec<String>,
    /// `#![noStd]` at its start: the module needs nothing beyond `std::core` and other `#![noStd]` modules.
    no_std: bool,
    /// Its functions with `#[deriveMacro(...)]`.
    generators: Vec<derive::Generator>,
    /// The generators that `use` brings: `Serialize` → `std::serde::Serialize`.
    generator_imports: HashMap<String, String>,
    /// What the file writes of the names its `use` brings.
    written: Written,
    /// Its `#[test]` functions, when they are left out of the program.
    tests: Vec<Func>,
}

struct Loader<'a> {
    /// The modules marked `#![noStd]` (for the checker: no `print` there).
    no_std_modules: HashSet<String>,
    root: PathBuf,
    std_dir: Option<PathBuf>,
    read: &'a dyn Fn(&Path) -> std::io::Result<String>,
    files: Vec<SourceFile>,
    mods: Vec<Module>,
    by_module: HashMap<String, usize>,
    links: Vec<(usize, Span, usize)>,
    /// See `Project::names`.
    use_names: Vec<(Span, String)>,
    errors: Vec<Diag>,
    warnings: Vec<Diag>,
    /// `sizeOf` is written somewhere outside the module that declares it.
    asks_sizes: bool,
    next_base: usize,
    /// `pub use std::heap::String;` in module `M`: `M::String` → `std::heap::String`.
    reexports: HashMap<String, String>,
    /// `pub use std::core::*;` in module `M`: `M` → `[std::core]`.
    glob_exports: HashMap<String, Vec<String>>,
    /// The same as `reexports` for generators.
    generator_reexports: HashMap<String, String>,
    /// Names that a file brings twice: the file, the second name, its full name and the message
    /// when neither of the two is a generator.
    clashes: Vec<(usize, Spanned<String>, String, Diag)>,
    /// The second of two `pub use` of one name: a trait and its generator (`split_generators`).
    pub_clashes: Vec<(String, String)>,
    /// How many of `mods` were scanned.
    scanned: usize,
    /// The code made by generators, with the module it belongs to (`None`: a file only for messages).
    generated: Vec<(SourceFile, Option<usize>)>,
    /// The modules whose generators are to run with this program (when it is one for generators).
    active: Vec<String>,
    /// Stop after the first file is parsed (`syntax_errors`).
    syntax_only: bool,
    /// One of them is needed for a `#[derive(...)]` in this program.
    cycle: bool,
    /// The parts with `#[cfg(...)]`, and per file what was left out.
    regions: Vec<crate::cfg_attr::Region>,
    twins: Vec<(usize, crate::cfg_attr::Twin)>,
}

/// The item a name stands for, through `pub use` (`std::prelude::String` → `std::heap::String`).
fn chase(reexports: &HashMap<String, String>, full: &str) -> String {
    let mut f = full.to_string();
    for _ in 0..32 {
        match reexports.get(&f) {
            Some(n) => f = n.clone(),
            None => break,
        }
    }
    f
}

/// Every name `use module::*` brings: (local name, full name before `chase`), recursively
/// through `pub use ...::*`. `pub_items` gives the `pub` items of a module.
fn glob_names(module: &str, reexports: &HashMap<String, String>, glob_exports: &HashMap<String, Vec<String>>, pub_items: &dyn Fn(&str) -> Vec<String>, seen: &mut HashSet<String>) -> Vec<(String, String)> {
    if !seen.insert(module.to_string()) {
        return Vec::new();
    }
    let mut out: Vec<(String, String)> = pub_items(module).into_iter().map(|n| (n.clone(), format!("{module}::{n}"))).collect();
    let prefix = format!("{module}::");
    let mut re: Vec<(&String, &String)> = reexports.iter().filter(|(k, _)| k.starts_with(&prefix) && !k[prefix.len()..].contains("::")).collect();
    re.sort();
    for (k, _) in re {
        out.push((k[prefix.len()..].to_string(), k.clone()));
    }
    for g in glob_exports.get(module).cloned().unwrap_or_default() {
        for x in glob_names(&g, reexports, glob_exports, pub_items, seen) {
            if !out.iter().any(|o| o.0 == x.0) {
                out.push(x);
            }
        }
    }
    out
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Loads the program that starts with `entry` (whose text is `src`), with all
/// modules it uses. `read` reads the other files. `check_only`: the program is
/// only checked, so a file that is a module (it has `pub` items and no `main`)
/// may be checked on its own.
pub fn load(
    entry: &Path,
    entry_name: &str,
    src: String,
    root: &Path,
    std_dir: Option<PathBuf>,
    read: &dyn Fn(&Path) -> std::io::Result<String>,
    check_only: bool,
) -> (Project, Result<Program, Vec<Diag>>) {
    let (project, result, _) = load_with(entry, entry_name, src, root, std_dir, read, check_only, Vec::new());
    (project, result)
}

/// `load` of a program with the generators of the modules `active` (see `derive.rs`); also
/// tells whether the program needs one of them itself.
#[allow(clippy::too_many_arguments)]
fn load_with(
    entry: &Path,
    entry_name: &str,
    src: String,
    root: &Path,
    std_dir: Option<PathBuf>,
    read: &dyn Fn(&Path) -> std::io::Result<String>,
    check_only: bool,
    active: Vec<String>,
) -> (Project, Result<Program, Vec<Diag>>, bool) {
    NO_STD.store(false, std::sync::atomic::Ordering::Relaxed);
    NO_MAIN.store(false, std::sync::atomic::Ordering::Relaxed);
    let mut l = Loader::new(root, std_dir, read, active);
    // A file inside the standard library checked on its own is that module.
    let entry_module = l
        .std_dir
        .as_ref()
        .and_then(|s| {
            let s = std::fs::canonicalize(s).ok()?;
            let e = std::fs::canonicalize(entry).ok()?;
            let rel = e.strip_prefix(&s).ok()?.with_extension("");
            let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
            Some(format!("std::{}", parts.join("::")))
        })
        .unwrap_or_default();
    l.add_file(entry.to_path_buf(), entry_name.to_string(), entry_module, src);
    l.scan_new();
    l.expand_derives();
    // A `#![noStd]` module may only use other `#![noStd]` modules.
    for (from, span, to) in l.links.clone() {
        if l.mods.get(from).is_some_and(|m| m.no_std) && l.mods.get(to).is_some_and(|m| !m.no_std) {
            let name = l.files[l.mods[to].file].module.clone();
            let mut d = Diag::new(span, format!("`{name}` needs the standard library (it is not marked `#![noStd]`), so a `#![noStd]` module cannot use it"));
            d.help("use only modules that start with `#![noStd]` (e.g. `std::core`, `std::ptr`, `std::math`)");
            l.errors.push(d);
        }
    }
    let no_std_modules: HashSet<String> = l.mods.iter().filter(|m| m.no_std).map(|m| l.files[m.file].module.clone()).collect();
    l.no_std_modules = no_std_modules;
    let result = l.finish(check_only);
    let names = l.use_names.iter().map(|(s, full)| (s.clone(), chase(&l.reexports, full))).collect();
    let mut project = Project { files: l.files, links: l.links, names, regions: l.regions };
    for (file, host) in l.generated {
        if let Some(host) = host {
            // Like a module that the file uses, and that uses the file.
            let made = project.files.len();
            project.links.push((host, file.base..file.base, made));
            project.links.push((made, file.base..file.base, host));
        }
        project.files.push(file);
    }
    (project, result, l.cycle)
}

/// The mistakes in the syntax of one file (for `flint fmt`). The files it uses are read
/// too, because the parser must know their types; when one of them is missing, the file
/// cannot be judged and nothing is reported.
pub fn syntax_errors(file: &Path, src: &str, root: &Path) -> Vec<Diag> {
    let read = |p: &Path| std::fs::read_to_string(p);
    let mut l = Loader::new(root, find_std(), &read, Vec::new());
    l.add_file(file.to_path_buf(), String::new(), String::new(), src.to_string());
    l.scan_new();
    if !l.errors.is_empty() {
        return Vec::new();
    }
    l.take_derives(0, &mut Vec::new());
    l.errors.clear();
    l.syntax_only = true;
    l.finish(true).err().unwrap_or_default()
}

impl<'a> Loader<'a> {
    fn new(root: &Path, std_dir: Option<PathBuf>, read: &'a dyn Fn(&Path) -> std::io::Result<String>, active: Vec<String>) -> Loader<'a> {
        Loader {
            root: root.to_path_buf(),
            std_dir,
            read,
            files: Vec::new(),
            mods: Vec::new(),
            by_module: HashMap::default(),
            links: Vec::new(),
            use_names: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            asks_sizes: false,
            next_base: 0,
            reexports: HashMap::default(),
            glob_exports: HashMap::default(),
            no_std_modules: HashSet::default(),
            generator_reexports: HashMap::default(),
            clashes: Vec::new(),
            pub_clashes: Vec::new(),
            scanned: 0,
            generated: Vec::new(),
            active,
            cycle: false,
            syntax_only: false,
            regions: Vec::new(),
            twins: Vec::new(),
        }
    }

    fn add_file(&mut self, path: PathBuf, name: String, module: String, src: String) -> usize {
        let base = self.next_base;
        self.next_base += src.len() + 1;
        let idx = self.files.len();
        self.by_module.insert(module.clone(), idx);
        self.files.push(SourceFile { name, path, module, src, base, origin: None });
        self.mods.push(Module {
            file: idx,
            tokens: Vec::new(),
            uses: Vec::new(),
            aliases: HashMap::default(),
            imports: HashMap::default(),
            deps: Vec::new(),
            program: None,
            globs: Vec::new(),
            no_std: false,
            generators: Vec::new(),
            generator_imports: HashMap::default(),
            written: Written::default(),
            tests: Vec::new(),
        });
        idx
    }

    /// Scans the files that are not yet, also those they load.
    fn scan_new(&mut self) {
        while self.scanned < self.mods.len() {
            self.scanned += 1;
            self.scan(self.scanned - 1);
        }
    }

    /// Tokens of the code of file `i`: the file itself, or code a generator made for it.
    fn add_tokens(&mut self, i: usize, tokens: Vec<(Token, Span)>) {
        let mut errors = Vec::new();
        let tokens = derive::lower_quotes(tokens, &|s| self.token_source(s), &mut errors);
        let found = crate::cfg_attr::leave_out(tokens, &self.setting(i), &mut errors, &mut self.warnings);
        self.regions.extend(found.regions);
        self.twins.extend(found.twin.filter(|_| !self.loose()).map(|t| (i, t)));
        let tokens = derive::take_compile_errors(found.tokens, &mut errors);
        self.errors.extend(errors);
        let (tokens, uses) = self.take_uses(tokens);
        let tokens = self.take_generators(i, tokens);
        let tokens = self.root_paths(i, tokens);
        let tokens = self.take_includes(i, tokens);
        self.asks_sizes |= self.files[self.mods[i].file].module != "std::mem" && tokens.iter().any(|(t, _)| matches!(t, Token::Ident(n) if n == "sizeOf"));
        self.mods[i].tokens.extend(tokens);
        for u in uses {
            self.resolve_use(i, &u);
            self.mods[i].uses.push(u);
        }
    }

    /// Whether the tests of file `i` are part of the program: not those of the standard library
    /// it uses (nor of a module that is loaded only to run its generators).
    fn has_tests(&self, i: usize) -> bool {
        tests() != Tests::LeaveOut && self.is_own(i)
    }

    /// Whether file `i` belongs to the program itself.
    fn is_own(&self, i: usize) -> bool {
        self.active.is_empty() && (i == 0 || !self.files[self.mods[i].file].module.starts_with("std::"))
    }

    /// What `cfg(...)` in file `i` is answered for.
    fn setting(&self, i: usize) -> crate::cfg::Setting {
        crate::cfg::Setting::current(self.has_tests(i))
    }

    /// The mistakes in the syntax of what `#[cfg(...)]` left out.
    fn mistakes_left_out(&mut self, i: usize, twin: &crate::cfg_attr::Twin, end: usize, extra: &ExtraNames) {
        let kept = (std::mem::take(&mut self.errors), std::mem::take(&mut self.warnings));
        let aliases = self.mods[i].aliases.clone();
        let mut take = |t: Vec<(Token, Span)>| {
            let (tokens, _) = self.take_uses(t);
            let errors = std::mem::take(&mut self.errors);
            (merge_paths(tokens, &aliases, &[], &mut HashSet::default(), &mut Vec::new()), errors)
        };
        let found = twin.mistakes(end, extra, &mut take);
        (self.errors, self.warnings) = kept;
        self.errors.extend(found);
    }

    /// Whether the program is read for `flint complete`: mistakes are passed over. (Not the
    /// program with the generators, which is compiled as always.)
    fn loose(&self) -> bool {
        self.active.is_empty() && complete::active()
    }

    /// The tokens of the unfinished file `i`, with a mark at the cursor when it is there.
    fn loose_tokens(&mut self, i: usize) -> Vec<(Token, Span)> {
        let f = &self.files[i];
        let mut tokens = lexer::lex_loose(&f.src);
        if let Some((line, col)) = complete::cursor(&f.path) {
            let context = complete::place_mark(&mut tokens, &f.src, complete::offset(&f.src, line, col));
            let module = f.module.clone();
            complete::with(|s| {
                s.context = Some(context);
                s.module = module;
            });
        }
        tokens
    }

    /// Lexes file `i`, reads its `use` declarations and loads the files they name.
    fn scan(&mut self, i: usize) {
        let base = self.files[i].base;
        let lexed = if self.loose() { Ok(self.loose_tokens(i)) } else { lexer::lex(&self.files[i].src) };
        let tokens = match lexed {
            Ok(t) => t,
            Err(diags) => {
                for mut d in diags {
                    shift_diag(&mut d, base);
                    self.errors.push(d);
                }
                return;
            }
        };
        let tokens: Vec<(Token, Span)> = tokens.into_iter().map(|(t, s)| (t, s.start + base..s.end + base)).collect();
        let tokens = self.take_inner_attrs(i, tokens);
        self.add_tokens(i, tokens);
        if self.loose() && complete::cursor(&self.files[i].path).is_some() {
            self.cursor_modules(i);
            self.find_unused(i);
        }
        // The prelude: every file sees the `pub` names of `std::prelude` (`String`,
        // `drop`...) as if it had `use std::prelude::*;` (with `--no-heap`: `std::preludeNoHeap`,
        // in a `#![noStd]` module: `std::core`).
        // Its own declarations and its `use` win over them.
        let prelude = self.prelude_of(i);
        let module = self.files[self.mods[i].file].module.clone();
        if module != format!("std::{prelude}") {
            if let Some(target) = self.std_module(prelude) {
                let full = format!("std::{prelude}");
                if !self.mods[i].globs.contains(&full) {
                    self.mods[i].globs.push(full);
                }
                if !self.mods[i].deps.contains(&target) {
                    self.mods[i].deps.push(target);
                }
                // Like a `use` at the start of the file (the native compiler
                // compiles what a file reaches through its links).
                let base = self.files[self.mods[i].file].base;
                self.links.push((i, base..base, target));
            }
        }
    }

    /// The module of `std` whose names file `i` has without a `use`.
    fn prelude_of(&self, i: usize) -> &'static str {
        if self.mods[i].no_std {
            "core"
        } else if NO_HEAP.load(std::sync::atomic::Ordering::Relaxed) {
            "preludeNoHeap"
        } else {
            "prelude"
        }
    }

    /// Puts the content of the file in the place of `includeStr("map.txt")` (a text, as if it
    /// were written there) and `includeBytes("logo.png")`, like Rust's `include_str!` and
    /// `include_bytes!`. The path starts at the folder of the source file and must be
    /// written out: the file is read before anything else is known about the program.
    /// Also puts `true` or `false` in the place of `cfg(...)` (see cfg.rs).
    fn take_includes(&mut self, i: usize, tokens: Vec<(Token, Span)>) -> Vec<(Token, Span)> {
        let setting = self.setting(i);
        let dir = self.files[self.mods[i].file].path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut out = Vec::with_capacity(tokens.len());
        let mut k = 0;
        while k < tokens.len() {
            if crate::cfg::is_cfg(&tokens, k) {
                let (yes, next) = crate::cfg::answer(&tokens, k, &setting, &mut self.errors, &mut self.warnings);
                if next > k {
                    let last = &tokens[(next - 1).min(tokens.len() - 1)].1;
                    out.push((if yes { Token::True } else { Token::False }, tokens[k].1.start..last.end));
                    k = next;
                    continue;
                }
            }
            let (token, at) = &tokens[k];
            let (text, empty) = match token {
                Token::IncludeStr => (true, Token::Str(String::new())),
                Token::IncludeBytes => (false, Token::Bytes(Vec::new().into())),
                _ => {
                    out.push(tokens[k].clone());
                    k += 1;
                    continue;
                }
            };
            let word = if text { "includeStr" } else { "includeBytes" };
            let example = if text { "includeStr(\"map.txt\")" } else { "includeBytes(\"logo.png\")" };
            if !matches!(tokens.get(k + 1), Some((Token::LParen, _))) {
                let mut d = Diag::new(at.clone(), format!("`{word}` needs the path of a file: `{example}`"));
                d.help(format!("`{word}` is a word of the language, so nothing else can have this name"));
                self.errors.push(d);
                out.push((empty, at.clone()));
                k += 1;
                continue;
            }
            // The `)` that belongs to the `(`.
            let mut depth = 0;
            let close = (k + 1..tokens.len()).find(|&j| {
                match tokens[j].0 {
                    Token::LParen => depth += 1,
                    Token::RParen => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            let Some(close) = close else {
                // (the parser reports the missing `)`)
                out.push((empty, at.clone()));
                k += 1;
                continue;
            };
            let span = at.start..tokens[close].1.end;
            let path = match &tokens[k + 2..close] {
                [(Token::Str(p), s)] | [(Token::Str(p), s), (Token::Comma, _)] => Some((p, s)),
                _ => None,
            };
            let value = match path {
                Some((p, s)) => self.included(&dir.join(p), p, s, text),
                None => {
                    let inside = if close > k + 2 { tokens[k + 2].1.start..tokens[close - 1].1.end } else { span.clone() };
                    let mut d = Diag::new(inside, format!("`{word}` needs one path written out in quotes: `{example}`"));
                    d.label("not a text literal");
                    d.help("the file is read while the program is compiled, before variables and constants have values");
                    self.errors.push(d);
                    None
                }
            };
            out.push((value.unwrap_or(empty), span));
            k = close + 1;
        }
        out
    }

    /// The content of an included file; an error at `span` when it cannot be read.
    fn included(&mut self, path: &Path, written: &str, span: &Span, text: bool) -> Option<Token> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                let mut d = Diag::new(span.clone(), format!("cannot read the file `{written}`: {e}"));
                d.label(format!("looked for `{}`", path.display()));
                d.help("the path starts at the folder of this source file");
                self.errors.push(d);
                return None;
            }
        };
        if !text {
            return Some(Token::Bytes(bytes.into()));
        }
        match String::from_utf8(bytes) {
            Ok(s) => Some(Token::Str(s)),
            Err(e) => {
                let mut d = Diag::new(span.clone(), format!("the file `{written}` is not a UTF-8 text"));
                d.label(format!("the byte at position {} does not belong there", e.utf8_error().valid_up_to()));
                d.help("save the file as UTF-8, or take its bytes with `includeBytes`");
                self.errors.push(d);
                None
            }
        }
    }

    /// A module of the standard library (`std::prelude`), loaded when it is not yet.
    fn std_module(&mut self, name: &str) -> Option<usize> {
        let module = format!("std::{name}");
        if let Some(&t) = self.by_module.get(&module) {
            return Some(t);
        }
        let path = self.std_dir.as_ref()?.join(format!("{name}.fl"));
        let src = (self.read)(&path).ok()?;
        Some(self.add_file(path, format!("std/{name}.fl"), module, src))
    }

    /// Takes the `use` declarations out of the tokens of a file.
    /// `#![noStd]`, `#![noMain]` at the start of a file (Rust's inner attributes):
    /// they belong to the whole program, so only the main file may have them.
    fn take_inner_attrs(&mut self, i: usize, tokens: Vec<(Token, Span)>) -> Vec<(Token, Span)> {
        let mut k = 0;
        // `#![cfg(...)]` is for `cfg_attr`; when it does not hold, the file is empty.
        let mut conditions: Vec<(Token, Span)> = Vec::new();
        while matches!(tokens.get(k), Some((Token::Hash, _))) && matches!(tokens.get(k + 1), Some((Token::Bang, _))) {
            if crate::cfg_attr::of_file(&tokens[k..]).is_some() {
                let Some(close) = derive::closing(&tokens, k + 2) else { break };
                conditions.extend_from_slice(&tokens[k..=close]);
                k = close + 1;
                if crate::cfg_attr::leave_out(conditions.clone(), &self.setting(i), &mut Vec::new(), &mut Vec::new()).regions.iter().any(|r| !r.active) {
                    break;
                }
                continue;
            }
            let start = tokens[k].1.start;
            let (Some((Token::LBracket, _)), Some((Token::Ident(name), name_span)), Some((Token::RBracket, end))) =
                (tokens.get(k + 2), tokens.get(k + 3), tokens.get(k + 4))
            else {
                self.errors.push(Diag::new(tokens[k].1.clone(), "write an attribute of the whole program as `#![noStd]` or `#![noMain]`"));
                break;
            };
            let span = start..end.end;
            match name.as_str() {
                // Any module may say it needs no standard library; in the main file it
                // makes the whole program one without it.
                "noStd" => {
                    self.mods[i].no_std = true;
                    // (`flint test` runs on this computer, so the program has the library there)
                    if i == 0 && tests() != Tests::Run {
                        NO_STD.store(true, std::sync::atomic::Ordering::Relaxed);
                        NO_HEAP.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                "noMain" if i == 0 && tests() == Tests::Run => {}
                "noMain" if i == 0 => NO_MAIN.store(true, std::sync::atomic::Ordering::Relaxed),
                "noMain" => {
                    let mut d = Diag::new(span.clone(), "`#![noMain]` belongs to the whole program, so it is written only at the start of the main file");
                    d.help("move it to the main file");
                    self.errors.push(d);
                }
                _ => self.errors.push(Diag::new(name_span.clone(), format!("unknown attribute `{name}`; a module knows `#![noStd]` (and the main file `#![noMain]`)"))),
            }
            k += 5;
        }
        conditions.into_iter().chain(tokens.into_iter().skip(k)).collect()
    }

    fn take_uses(&mut self, tokens: Vec<(Token, Span)>) -> (Vec<(Token, Span)>, Vec<UseDecl>) {
        let mut out = Vec::with_capacity(tokens.len());
        let mut uses = Vec::new();
        let mut depth = 0i32;
        let mut i = 0;
        while i < tokens.len() {
            let (t, span) = &tokens[i];
            match t {
                Token::LBrace => depth += 1,
                Token::RBrace => depth -= 1,
                _ => {}
            }
            // `pub use ...;`: passes the names on to the files that use this one.
            let is_pub = *t == Token::Pub && matches!(tokens.get(i + 1), Some((Token::Use, _)));
            if is_pub {
                i += 1;
            }
            let t = &tokens[i].0;
            if *t != Token::Use {
                out.push(tokens[i].clone());
                i += 1;
                continue;
            }
            // Find the end of the declaration (`;`).
            let start = i;
            let mut end = i + 1;
            while end < tokens.len()
                && !matches!(
                    tokens[end].0,
                    Token::Semi | Token::Use | Token::Fn | Token::RBrace | Token::Struct | Token::Enum | Token::Impl
                        | Token::Trait | Token::Pub | Token::Type | Token::Copy | Token::Const | Token::Static | Token::Mut
                )
                // two names in a row: the `;` is missing (`use physics` `void fn ...`)
                && !(matches!(tokens[end].0, Token::Ident(_)) && matches!(tokens[end - 1].0, Token::Ident(_)))
            {
                if tokens[end].0 == Token::LBrace {
                    // `{ a, b }` of the item list
                    while end < tokens.len() && !matches!(tokens[end].0, Token::RBrace | Token::Semi) {
                        end += 1;
                    }
                    if end < tokens.len() && tokens[end].0 == Token::RBrace {
                        end += 1;
                    }
                    continue;
                }
                end += 1;
            }
            if depth > 0 {
                let mut d = Diag::new(span.clone(), "`use` must be written at the top level of a file");
                d.label("inside `{ }`");
                d.help("move the `use` to the start of the file, outside of functions and other declarations");
                self.errors.push(d);
            } else {
                match parse_use(&tokens[start..end.min(tokens.len())], tokens.get(end)) {
                    Ok(mut u) => {
                        u.is_pub = is_pub;
                        if is_pub && u.c_header.is_some() {
                            let mut d = Diag::new(span.clone(), "`pub use c` is not supported");
                            d.help("write `use c \"...\";` in each file that needs the C functions");
                            self.errors.push(d);
                        }
                        uses.push(u)
                    }
                    Err(d) => self.errors.push(d),
                }
            }
            i = if end < tokens.len() && tokens[end].0 == Token::Semi { end + 1 } else { end };
        }
        (out, uses)
    }

    /// Finds the file a `use` names, loads it, and records the names it brings in.
    fn resolve_use(&mut self, i: usize, u: &UseDecl) {
        self.resolve_use_as(i, u, true);
    }

    /// `named`: the `use` gives names to the file. Without it only the module is loaded.
    fn resolve_use_as(&mut self, i: usize, u: &UseDecl, named: bool) {
        if let Some(h) = &u.c_header {
            return self.resolve_c_use(i, u, h);
        }
        let segs: Vec<&str> = u.path.iter().map(|s| s.0.as_str()).collect();
        let whole = u.path.first().unwrap().1.start..u.path.last().unwrap().1.end;
        let is_std = segs[0] == "std";
        let (dir, rest, dir_name) = if is_std {
            let Some(std) = self.std_dir.clone() else {
                let mut d = Diag::new(u.path[0].1.clone(), "the standard library (folder `std`) was not found");
                d.help("Flint looks for `std` next to the `flint` program and in the folders above it; you can also set the environment variable FLINT_STD to its path");
                self.errors.push(d);
                return;
            };
            (std, &segs[1..], "std/".to_string())
        } else {
            (self.root.clone(), &segs[..], String::new())
        };
        if let Some(m) = rest.first().filter(|m| is_std && matches!(**m, "heap" | "alloc") && NO_HEAP.load(std::sync::atomic::Ordering::Relaxed)) {
            if u.is_pub {
                // A module that passes on something with the heap (`std::sync` and `Arc`)
                // has the rest without it.
                return;
            }
            let why = if NO_STD.load(std::sync::atomic::Ordering::Relaxed) { "a `#![noStd]` program has no heap" } else { "the heap is turned off (`--no-heap`)" };
            let mut d = Diag::new(whole, format!("{why}, so `std::{m}` cannot be used"));
            d.label("needs the heap");
            d.help("use the fixed-capacity types of `std::heapless` instead (e.g. `use std::heapless::List;`), or run without `--no-heap`");
            self.errors.push(d);
            return;
        }
        if is_std && rest.first() == Some(&"collections") {
            let mut d = Diag::new(whole, "`std::collections` was split into `std::heapless` and `std::heap`");
            d.label("no module `std::collections`");
            d.help("fixed-capacity `List<T, N>` and `Set<E>` are in `std::heapless` (e.g. `use std::heapless::{List, Set};`); the growing `List<T>` is in `std::heap`");
            self.errors.push(d);
            return;
        }
        if rest.is_empty() {
            let mut d = Diag::new(whole, "`use std;` names the whole standard library");
            d.help("name a module of it, e.g. `use std::math;` or `use std::math::max;`");
            self.errors.push(d);
            return;
        }
        let file_of = |parts: &[&str]| dir.join(parts.join("/")).with_extension("fl");
        // `[modules] board = "boards/esp32.fl"` in flint.toml: the name stands for that file.
        let mapped = if is_std { None } else { MODULE_MAP.lock().ok().and_then(|m| m.get(segs[0]).cloned()) };
        let (n_mod, item, path, module, name) = if let Some(file) = mapped {
            if !file.is_file() {
                let mut d = Diag::new(whole, format!("`{}` stands for `{}` (in flint.toml), but there is no such file", segs[0], file.display()));
                d.help("fix the path under [modules] in flint.toml");
                self.errors.push(d);
                return;
            }
            if segs.len() > 2 || (segs.len() == 2 && u.items.is_some()) {
                let mut d = Diag::new(whole, format!("`{}` is one file, so it has no modules inside", segs[0]));
                d.help(format!("write `use {};` or `use {}::Name;`", segs[0], segs[0]));
                self.errors.push(d);
                return;
            }
            let item = (segs.len() == 2).then(|| u.path.last().unwrap().clone());
            let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            (1, item, file, segs[0].to_string(), name)
        } else {
            // `use a.b;` where `a/b.fl` is a module, or `use a.b;` where `b` is an item of `a.fl`.
            let (n_mod, item) = if u.items.is_some() || file_of(rest).is_file() {
                (rest.len(), None)
            } else if rest.len() >= 2 && file_of(&rest[..rest.len() - 1]).is_file() {
                (rest.len() - 1, Some(u.path.last().unwrap().clone()))
            } else {
                self.module_not_found(&dir, rest, &dir_name, u, whole);
                return;
            };
            let mod_parts = &rest[..n_mod];
            let path = file_of(mod_parts);
            if !path.is_file() {
                self.module_not_found(&dir, mod_parts, &dir_name, u, whole);
                return;
            }
            let module = if is_std {
                format!("std::{}", mod_parts.join("::"))
            } else {
                mod_parts.join("::")
            };
            (n_mod, item, path, module, format!("{dir_name}{}.fl", mod_parts.join("/")))
        };
        let mod_span = u.path[0].1.start..u.path[segs.len() - rest.len() + n_mod - 1].1.end;
        if same_file(&path, &self.files[0].path) && self.files[0].module.is_empty() {
            let mut d = Diag::new(mod_span, "the main file cannot be used as a module");
            d.help("move the shared code to its own file, e.g. `shared.fl`, and `use shared;` in both files");
            self.errors.push(d);
            return;
        }
        let target = match self.by_module.get(&module) {
            Some(&t) => t,
            None => {
                let src = match (self.read)(&path) {
                    Ok(s) => s,
                    Err(e) => {
                        self.errors.push(Diag::new(mod_span, format!("cannot read `{}`: {e}", path.display())));
                        return;
                    }
                };
                self.add_file(path, name, module.clone(), src)
            }
        };
        self.links.push((i, u.span.clone(), target));
        if !self.mods[i].deps.contains(&target) {
            self.mods[i].deps.push(target);
        }
        if !named {
            return;
        }
        let here = self.files[self.mods[i].file].module.clone();
        if u.glob {
            if u.alias.is_some() || item.is_some() {
                let mut d = Diag::new(whole, "`*` must follow the name of a module");
                d.help("write e.g. `use std::math::*;`");
                self.errors.push(d);
                return;
            }
            if !self.mods[i].globs.contains(&module) {
                self.mods[i].globs.push(module.clone());
            }
            if u.is_pub {
                self.glob_exports.entry(here).or_default().push(module);
            }
            return;
        }
        if u.is_pub && u.items.is_none() && item.is_none() {
            let mut d = Diag::new(whole, "`pub use` of a whole module is not supported");
            d.help(format!("pass on single names (`pub use {}::{{...}};`) or all of them (`pub use {}::*;`)", module, module));
            self.errors.push(d);
            return;
        }
        let is_pub = u.is_pub;
        let bring = |l: &mut Self, local: Spanned<String>, full: Option<String>| {
            if let (true, Some(full)) = (is_pub, &full) {
                let key = qualify(&here, &local.0);
                if l.reexports.contains_key(&key) {
                    l.pub_clashes.push((key, full.clone()));
                } else {
                    l.reexports.insert(key, full.clone());
                }
            }
            if let Some(prev) = l.mods[i].aliases.get(&local.0).map(|a| a.1.clone()).or_else(|| l.mods[i].imports.get(&local.0).map(|a| a.1.clone())) {
                let mut d = Diag::new(local.1.clone(), format!("`{}` is already used by another `use`", local.0));
                d.note(prev, "first used here");
                d.help(format!("give one of them another name with `as`, e.g. `as {}2`", local.0));
                match full {
                    // A generator and an item may have the same name (`split_generators`).
                    Some(full) if l.mods[i].imports.contains_key(&local.0) => l.clashes.push((i, local, full, d)),
                    _ => l.errors.push(d),
                }
                return;
            }
            match full {
                None => {
                    l.mods[i].aliases.insert(local.0, (module.clone(), local.1));
                }
                Some(full) => {
                    l.mods[i].imports.insert(local.0, (full, local.1));
                }
            }
        };
        match (&u.items, item) {
            (Some(items), _) => {
                for (name, alias) in items {
                    let full = format!("{module}::{}", name.0);
                    self.use_names.extend(std::iter::once(name).chain(alias).map(|n| (n.1.clone(), full.clone())));
                    let local = alias.clone().unwrap_or_else(|| name.clone());
                    bring(self, local, Some(full));
                }
            }
            (None, Some(item)) => {
                let full = format!("{module}::{}", item.0);
                self.use_names.extend(std::iter::once(&item).chain(&u.alias).map(|n| (n.1.clone(), full.clone())));
                let local = u.alias.clone().unwrap_or(item);
                bring(self, local, Some(full));
            }
            (None, None) => {
                let local = u.alias.clone().unwrap_or_else(|| u.path.last().unwrap().clone());
                bring(self, local, None);
            }
        }
    }

    /// `use c "zlib.h";`: clang reads the header, Flint makes a module of
    /// its declarations (cached in `build/c/`), and the module is used like
    /// `use zlib;` (`zlib::compress(...)`).
    fn resolve_c_use(&mut self, i: usize, u: &UseDecl, h: &Spanned<String>) {
        let stem = u.path[0].0.clone();
        let module = format!("c::{stem}");
        let target = match self.by_module.get(&module) {
            Some(&t) => t,
            None => {
                let here = self.files[i].path.parent().map(Path::to_path_buf).unwrap_or_default();
                let mut dirs = vec![here.clone()];
                if !same_file(&here, &self.root) {
                    dirs.push(self.root.clone());
                }
                match crate::cimport::import(&h.0, &dirs, &self.root.join("build").join("c"), &stem) {
                    Ok(g) => {
                        let name = g.path.strip_prefix(&self.root).map(|p| p.display().to_string()).unwrap_or_else(|_| g.path.display().to_string());
                        self.add_file(g.path, name, module.clone(), g.src)
                    }
                    Err(e) => {
                        let mut d = Diag::new(h.1.clone(), e);
                        d.label("this C header");
                        d.help("the header is looked for in the folder of this file, the project folder, folders given with `-I DIR`, and clang's system folders");
                        self.errors.push(d);
                        return;
                    }
                }
            }
        };
        self.links.push((i, u.span.clone(), target));
        if !self.mods[i].deps.contains(&target) {
            self.mods[i].deps.push(target);
        }
        let local = u.alias.clone().unwrap_or_else(|| u.path[0].clone());
        if let Some(prev) = self.mods[i].aliases.get(&local.0).map(|a| a.1.clone()).or_else(|| self.mods[i].imports.get(&local.0).map(|a| a.1.clone())) {
            let mut d = Diag::new(local.1.clone(), format!("`{}` is already used by another `use`", local.0));
            d.note(prev, "first used here");
            d.help(format!("give one of them another name with `as`, e.g. `use c \"{}\" as {}2;`", h.0, local.0));
            self.errors.push(d);
            return;
        }
        self.mods[i].aliases.insert(local.0, (module, local.1));
    }

    fn module_not_found(&mut self, dir: &Path, parts: &[&str], dir_name: &str, u: &UseDecl, whole: Span) {
        let shown = format!("{dir_name}{}", parts.join("/"));
        let folder = dir.join(parts.join("/"));
        let mut d = Diag::new(whole, format!("module `{}` not found", u.path.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join("::")));
        if folder.is_dir() {
            let mut names: Vec<String> = std::fs::read_dir(&folder)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter_map(|e| {
                            let p = e.path();
                            (p.extension().is_some_and(|x| x == "fl")).then(|| p.file_stem().unwrap().to_string_lossy().to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            d.label("this is a folder");
            if names.is_empty() {
                d.help(format!("`{shown}` is a folder without `.fl` files; name a module (a file) in a `use`"));
            } else {
                let path: Vec<&str> = u.path.iter().map(|s| s.0.as_str()).collect();
                d.help(format!(
                    "`{shown}` is a folder; name a module in it, e.g. `use {}::{};` (it has: {})",
                    path.join("::"),
                    names[0],
                    names.join(", ")
                ));
            }
        } else {
            d.help(format!("Flint looked for the file `{shown}.fl`; paths start in the folder of the main file (`std::` starts in the standard library)"));
        }
        self.errors.push(d);
    }

    /// Before the names are known: the module of `::std::math::` at the cursor of file `i`,
    /// and the files and folders for `use std::`.
    fn cursor_modules(&mut self, i: usize) {
        use complete::Context;
        let context = complete::with(|s| s.context.clone()).flatten();
        match context {
            Some(Context::Path { segs, root: true }) => {
                let segs: Vec<Spanned<String>> = segs.into_iter().map(|s| (s, 0..0)).collect();
                if !segs.is_empty() {
                    self.root_module(i, &segs);
                }
            }
            _ => {}
        }
        match complete::with(|s| s.context.clone()).flatten() {
            Some(Context::Use { path, .. } | Context::Path { segs: path, root: true }) => {
                let (dir, rest) = match path.first().map(String::as_str) {
                    Some("std") => (self.std_dir.clone().unwrap_or_default(), &path[1..]),
                    _ => (self.root.clone(), &path[..]),
                };
                let mut found: Vec<(String, String)> = Vec::new();
                if path.is_empty() {
                    found.push(("std".into(), "the standard library".into()));
                    let mapped = MODULE_MAP.lock().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
                    found.extend(mapped.into_iter().map(|m| (m, String::new())));
                }
                let entries = std::fs::read_dir(dir.join(rest.join("/"))).into_iter().flatten().filter_map(|e| e.ok());
                for p in entries.map(|e| e.path()) {
                    let name = p.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let has_files = |p: &Path| std::fs::read_dir(p).into_iter().flatten().filter_map(|e| e.ok()).any(|e| e.path().extension().is_some_and(|x| x == "fl"));
                    let module = p.extension().is_some_and(|x| x == "fl") && !same_file(&p, &self.files[0].path) && !same_file(&p, &self.files[i].path);
                    if module || p.is_dir() && has_files(&p) {
                        found.push((name, String::new()));
                    }
                }
                complete::with(|s| s.modules = found);
            }
            _ => {}
        }
    }

    /// Keeps what the names in the file with the cursor (module `i`) stand for.
    fn cursor_names(&self, i: usize, names: &HashMap<String, String>, own: &HashSet<String>, table: &HashMap<String, ItemInfo>) {
        use complete::Context;
        let context = complete::with(|s| s.context.clone()).flatten();
        let here = self.files[self.mods[i].file].module.clone();
        let aliases = &self.mods[i].aliases;
        let module = match &context {
            Some(Context::Path { segs, root: true }) => Some(segs.join("::")),
            Some(Context::Path { segs, .. }) => match &segs[..] {
                [m] => aliases.get(m).map(|a| a.0.clone()),
                _ => None,
            },
            Some(Context::Use { path, .. }) => Some(path.join("::")),
            _ => None,
        };
        let items = |m: &str| -> Vec<String> {
            table.iter().filter(|(k, v)| v.is_pub && k.rsplit_once("::").is_some_and(|(km, _)| km == m)).map(|(k, _)| k.rsplit_once("::").unwrap().1.to_string()).collect()
        };
        let of_module = module.filter(|m| self.by_module.contains_key(m)).map(|m| {
            let all = glob_names(&m, &self.reexports, &self.glob_exports, &items, &mut HashSet::default());
            all.into_iter().map(|(n, full)| (n, chase(&self.reexports, &full))).collect::<Vec<_>>()
        });
        complete::with(|s| {
            s.names = names.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
            s.names.extend(own.iter().filter(|n| !names.contains_key(*n)).map(|n| (n.clone(), qualify(&here, n))));
            if !matches!(context, Some(Context::Use { .. } | Context::Path { root: true, .. })) {
                s.modules = aliases.iter().map(|(a, m)| (a.clone(), m.0.clone())).collect();
            }
            s.of_module = of_module;
            s.kinds = table.iter().map(|(k, v)| (k.clone(), if v.kind == Kind::Global { "constant" } else { v.kind.word() })).collect();
        });
    }

    /// Parses all files, checks the names they use and merges them into one program.
    fn finish(&mut self, check_only: bool) -> Result<Program, Vec<Diag>> {
        // Names that the parser of each file must know: structs, enums and
        // generics declared in every module (with the module in front).
        let live = self.live();
        let mut decl_names: Vec<ExtraNames> = Vec::new();
        for m in &self.mods {
            let mut x = ExtraNames::default();
            let t = &m.tokens;
            for w in t.windows(2) {
                match (&w[0].0, &w[1].0) {
                    (Token::Struct, Token::Ident(n)) => {
                        x.structs.insert(n.clone());
                    }
                    (Token::Ident(u), Token::Ident(n)) if u == "union" => {
                        x.structs.insert(n.clone());
                    }
                    (Token::Enum, Token::Ident(n)) => {
                        x.enums.insert(n.clone());
                    }
                    _ => {}
                }
            }
            for w in t.windows(3) {
                if let (Token::Fn | Token::Struct | Token::Enum, Token::Ident(n), Token::Lt) = (&w[0].0, &w[1].0, &w[2].0) {
                    x.generics.insert(n.clone());
                }
                if let (Token::Ident(u), Token::Ident(n), Token::Lt) = (&w[0].0, &w[1].0, &w[2].0) {
                    if u == "union" {
                        x.generics.insert(n.clone());
                    }
                }
            }
            decl_names.push(x);
        }
        let mut to_parse = Vec::new();
        let mut twins = Vec::new();
        for i in (0..self.mods.len()).filter(|i| if self.syntax_only { *i == 0 } else { live.contains(i) }) {
            let mut extra = ExtraNames::default();
            extra.methods.extend(decl_names.iter().flat_map(|x| x.generics.iter().cloned()));
            for (j, x) in decl_names.iter().enumerate() {
                let module = &self.files[self.mods[j].file].module;
                if module.is_empty() {
                    continue;
                }
                extra.structs.extend(x.structs.iter().map(|n| format!("{module}::{n}")));
                extra.enums.extend(x.enums.iter().map(|n| format!("{module}::{n}")));
                extra.generics.extend(x.generics.iter().map(|n| format!("{module}::{n}")));
            }
            // `geo::Point` through `pub use`.
            for k in self.reexports.keys() {
                let full = chase(&self.reexports, k);
                let Some((m, name)) = full.rsplit_once("::") else { continue };
                let Some(&j) = self.by_module.get(m) else { continue };
                let x = &decl_names[j];
                if x.structs.contains(name) {
                    extra.structs.insert(k.clone());
                }
                if x.enums.contains(name) {
                    extra.enums.insert(k.clone());
                }
                if x.generics.contains(name) {
                    extra.generics.insert(k.clone());
                }
            }
            // The names of `use ...::*` (and the prelude), for the parser.
            let mut seen = HashSet::default();
            let mut globbed: Vec<(String, (String, Span))> = Vec::new();
            for g in self.mods[i].globs.clone() {
                let by_module = &self.by_module;
                let decl = &decl_names;
                let items = |m: &str| -> Vec<String> {
                    by_module.get(m).map(|&j| decl[j].structs.iter().chain(&decl[j].enums).chain(&decl[j].generics).cloned().collect()).unwrap_or_default()
                };
                for (local, full) in glob_names(&g, &self.reexports, &self.glob_exports, &items, &mut seen) {
                    globbed.push((local, (full, 0..0)));
                }
            }
            let explicit: Vec<(String, (String, Span))> = self.mods[i].imports.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
            for (local, (full, _)) in explicit.iter().chain(&globbed) {
                let full = &chase(&self.reexports, full);
                let Some((module, name)) = full.rsplit_once("::") else { continue };
                let Some(&j) = self.by_module.get(module) else { continue };
                let x = &decl_names[j];
                if x.structs.contains(name) {
                    extra.structs.insert(local.clone());
                }
                if x.enums.contains(name) {
                    extra.enums.insert(local.clone());
                }
                if x.generics.contains(name) {
                    extra.generics.insert(local.clone());
                }
            }
            let m = &mut self.mods[i];
            let skip = if tests() == Tests::LeaveOut { unused_use::test_bodies(&m.tokens) } else { Vec::new() };
            let tokens = merge_paths(std::mem::take(&mut m.tokens), &m.aliases, &skip, &mut m.written.modules, &mut self.errors);
            let f = &self.files[self.mods[i].file];
            // (generated code comes after the end of the file)
            let end = tokens.last().map_or(0, |t| t.1.end).max(f.base + f.src.len());
            twins.extend(self.twins.iter().filter(|t| t.0 == i).map(|t| (i, t.1.clone(), end, extra.clone())));
            to_parse.push((i, tokens, end, extra));
        }
        for (i, twin, end, extra) in twins {
            self.mistakes_left_out(i, &twin, end, &extra);
        }
        let parsed = if self.loose() {
            let mut out = Vec::new();
            for (i, tokens, end, mut extra) in to_parse {
                // (the declarations of a file are also parsed one by one)
                extra.structs.extend(decl_names[i].structs.iter().cloned());
                extra.enums.extend(decl_names[i].enums.iter().cloned());
                extra.generics.extend(decl_names[i].generics.iter().cloned());
                out.push((i, tokens, end, extra));
            }
            let texts: Vec<crate::repair::Text> = self.mods.iter().map(|m| &self.files[m.file]).map(|f| crate::repair::Text { src: &f.src, base: f.base }).collect();
            parse_all(out, &|i, tokens, end, extra| {
                let r = crate::repair::parse(tokens, end, extra, &texts[i]);
                Ok((r.program, r.around))
            })
        } else {
            parse_all(to_parse, &|_, tokens, end, extra| parser::parse_module(tokens, end, extra).map(|p| (p, None)))
        };
        for (i, parsed) in parsed {
            let parsed = parsed.map(|(p, around)| {
                if around.is_some() {
                    complete::with(|s| s.around = around);
                }
                p
            });
            match parsed {
                Ok(mut p) => {
                    if !self.has_tests(i) {
                        let (left_out, funcs) = std::mem::take(&mut p.funcs).into_iter().partition(|f| f.test.is_some());
                        p.funcs = funcs;
                        if self.is_own(i) {
                            self.mods[i].tests = left_out;
                        }
                    }
                    if tests() == Tests::Run {
                        // (the tests run on this computer, where a panic has its own way out)
                        p.funcs.retain(|f| !f.panic_handler);
                    }
                    self.mods[i].program = Some(p);
                }
                Err(diags) => self.errors.extend(diags),
            }
        }
        if !self.errors.is_empty() && !self.loose() || self.syntax_only {
            return Err(std::mem::take(&mut self.errors));
        }

        // Every top-level item by its full name.
        let mut table: HashMap<String, ItemInfo> = HashMap::default();
        for m in &self.mods {
            let module = self.files[m.file].module.clone();
            let Some(p) = &m.program else { continue };
            for (name, kind) in item_names(p) {
                let full = qualify(&module, &name);
                table.insert(
                    full,
                    ItemInfo {
                        module: module.clone(),
                        is_pub: p.vis.pub_items.contains(&name),
                        kind,
                    },
                );
            }
        }

        // Check what each `use` brings in, then rename.
        let mut inner: Vec<(String, String)> = Vec::new();
        // The files whose `use` declarations are looked at: those of the program.
        let quiet = self.loose() || self.syntax_only;
        let own_files: HashSet<usize> = (0..self.mods.len())
            .filter(|&i| live.contains(&i) && !quiet)
            .filter(|&i| if i == 0 { self.active.is_empty() } else { !["std::", "c::"].iter().any(|p| self.files[self.mods[i].file].module.starts_with(p)) })
            .collect();
        let own_file = |i: usize| own_files.contains(&i);
        let main_items: HashMap<String, bool> = self.mods[0].program.iter().flat_map(item_names).map(|(n, k)| (n, !matches!(k, Kind::Func | Kind::Global))).collect();
        for i in (0..self.mods.len()).filter(|i| live.contains(i)) {
            let module = self.files[self.mods[i].file].module.clone();
            let own: HashSet<String> = item_names(self.mods[i].program.as_ref().unwrap()).into_iter().map(|x| x.0).collect();
            let mut imports: Vec<(String, (String, Span))> = self.mods[i].imports.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
            imports.sort_by_key(|x| x.1 .1.start);
            for (_, (full, _)) in imports.iter_mut() {
                *full = chase(&self.reexports, full);
            }
            for (local, (full, span)) in &imports {
                self.check_item(&table, full, span, &module);
                if own.contains(local) {
                    let mut d = Diag::new(span.clone(), format!("`{local}` is both brought in by `use` and declared in this file"));
                    d.help(format!("give the imported one another name: `use {} as {local}2;`", full));
                    self.errors.push(d);
                }
            }
            let mut aliases: Vec<(String, (String, Span))> = self.mods[i].aliases.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
            aliases.sort_by_key(|x| x.1 .1.start);
            for (alias, (m, span)) in &aliases {
                if own.contains(alias) {
                    let mut d = Diag::new(span.clone(), format!("`{alias}` is both the name of a module here and declared in this file"));
                    d.help(format!("give the module another name: `use {m} as {alias}Module;`"));
                    self.errors.push(d);
                }
            }
            let mut names: HashMap<String, String> = HashMap::default();
            if !module.is_empty() {
                for n in &own {
                    names.insert(n.clone(), qualify(&module, n));
                }
            }
            for (local, (full, _)) in &imports {
                names.insert(local.clone(), full.clone());
            }
            // `use ...::*` and the prelude: only names not declared or imported here.
            let mut seen = HashSet::default();
            for g in self.mods[i].globs.clone() {
                let items = |m: &str| -> Vec<String> {
                    table.iter().filter(|(k, v)| v.is_pub && k.rsplit_once("::").is_some_and(|(km, _)| km == m)).map(|(k, _)| k.rsplit_once("::").unwrap().1.to_string()).collect()
                };
                for (local, full) in glob_names(&g, &self.reexports, &self.glob_exports, &items, &mut seen) {
                    if own.contains(&local) || names.contains_key(&local) || self.mods[i].aliases.contains_key(&local) {
                        continue;
                    }
                    let full = chase(&self.reexports, &full);
                    // A private item passed on by `pub use` is still private.
                    if table.get(&full).is_some_and(|t| t.is_pub || t.module == module) {
                        if own_file(i) {
                            self.mods[i].written.from_glob.insert(local.clone(), (g.clone(), full.clone()));
                        }
                        names.insert(local, full);
                    }
                }
            }
            if self.loose() && complete::cursor(&self.files[self.mods[i].file].path).is_some() {
                self.cursor_names(i, &names, &own, &table);
            }
            let mut r = Renamer {
                reexports: &self.reexports,
                module: module.clone(),
                names,
                aliases: self.mods[i].aliases.iter().map(|(a, (m, _))| (a.clone(), m.clone())).collect(),
                table: &table,
                scopes: Vec::new(),
                main_items: &main_items,
                errors: Vec::new(),
                files: &self.files,
                by_module: &self.by_module,
                ret_mut: Vec::new(),
            this_amp: false,
                lifetimes: HashMap::default(),
                stand_ins: HashMap::default(),
                inner_fns: BTreeMap::new(),
                inner_consts: BTreeMap::new(),
                const_uses: Vec::new(),
                asks_traits: Default::default(),
                written: std::mem::take(&mut self.mods[i].written),
            };
            let mut p = self.mods[i].program.take().unwrap();
            r.program(&mut p);
            p.asks_traits = std::mem::take(&mut r.asks_traits);
            contract_texts(&mut p, &self.files[self.mods[i].file]);
            self.errors.append(&mut r.errors);
            p.lifetimes.extend(std::mem::take(&mut r.lifetimes));
            self.mods[i].written = r.written;
            let made = p.funcs.iter().map(|f| &f.name.0).chain(p.globals.iter().map(|g| &g.name.0));
            inner.extend(made.filter(|n| n.contains(crate::same_names::SAME_MARK)).map(|n| (n.clone(), module.clone())));
            self.mods[i].program = Some(p);
        }

        let open_uses = {
            let mut written: HashMap<usize, Written> = own_files.iter().map(|&i| (i, std::mem::take(&mut self.mods[i].written))).collect();
            for w in written.values_mut() {
                w.globs.extend(w.names.iter().filter_map(|n| w.from_glob.get(n)).map(|g| g.0.clone()));
            }
            if self.errors.is_empty() { self.open_uses(&mut written, &|n| table.get(n).is_some_and(|t| t.kind == Kind::Trait)) } else { OpenUses::default() }
        };

        // The merged program: used modules first (so their globals are set first).
        let mut order = Vec::new();
        let mut seen = HashSet::default();
        fn visit(i: usize, mods: &[Module], seen: &mut HashSet<usize>, order: &mut Vec<usize>) {
            if !seen.insert(i) {
                return;
            }
            for &d in &mods[i].deps {
                visit(d, mods, seen, order);
            }
            order.push(i);
        }
        visit(0, &self.mods, &mut seen, &mut order);

        let mut out = Program {
            same_names: Default::default(),
            consts: Default::default(),
            aliases: Vec::new(),
            structs: Vec::new(),
            enums: vec![parser::option_decl(if main_items.contains_key("T") { "Tʹ" } else { "T" })],
            impls: Vec::new(),
            traits: Vec::new(),
            funcs: Vec::new(),
            globals: Vec::new(),
            global_asm: Vec::new(),
            warnings: self.warnings.clone(),
            open_uses,
            asks_sizes: self.asks_sizes,
            asks_traits: Default::default(),
            vis: Visibility::default(),
            lifetimes: HashMap::default(),
        };
        for f in &self.files {
            out.vis.files.push((f.base..f.base + f.src.len(), f.module.clone(), f.name.clone()));
        }
        // Generated code belongs to the file with the `derive`.
        for (f, host) in &self.generated {
            if let Some(host) = host {
                let host = &self.files[self.mods[*host].file];
                out.vis.files.push((f.base..f.base + f.src.len(), host.module.clone(), host.name.clone()));
            }
        }
        for (full, info) in &table {
            out.vis.item_module.insert(full.clone(), info.module.clone());
        }
        out.vis.item_module.extend(inner);
        let entry_is_library = {
            let p = self.mods[0].program.as_ref().unwrap();
            !p.funcs.iter().any(|f| f.name.0 == "main" || f.name.0.ends_with(".main")) && !p.vis.pub_items.is_empty()
        };
        let no_main = !self.mods[0].program.as_ref().unwrap().funcs.iter().any(|f| f.name.0 == "main");
        let has_tests = self.mods[0].program.as_ref().unwrap().funcs.iter().any(|f| f.test.is_some());
        out.vis.library = check_only && (entry_is_library || no_main && has_tests) || tests() == Tests::Run && no_main;
        out.vis.no_std_modules = std::mem::take(&mut self.no_std_modules);
        for i in order {
            let module = self.files[self.mods[i].file].module.clone();
            let p = self.mods[i].program.take().unwrap();
            for s in &p.structs {
                for f in &s.fields {
                    if !f.is_pub {
                        out.vis.private_fields.insert((s.name.0.clone(), f.name.0.clone()));
                    }
                }
            }
            for imp in &p.impls {
                let owner = table.get(&imp.target.0).map(|t| t.module.clone());
                if imp.trait_name.is_none() {
                    if let Some(owner) = &owner {
                        if *owner != module && !imp.target.0.contains('<') {
                            let mut d = Diag::new(imp.target.1.clone(), format!("methods of `{}` can only be added in the file where it is declared", imp.target.0));
                            d.help(format!(
                                "add them in `{}`, or write a function here that takes a `{}`",
                                file_name(&self.files, &self.by_module, owner),
                                imp.target.0
                            ));
                            self.errors.push(d);
                        }
                    }
                    for m in &imp.methods {
                        if m.pub_span.is_none() {
                            out.vis.private_methods.insert((imp.target.0.clone(), m.func.name.0.clone()));
                        }
                    }
                } else {
                    for c in &imp.consts {
                        if let Some(s) = &c.pub_span {
                            let mut d = Diag::new(s.clone(), "constants of a trait are public with the trait; `pub` is not written here");
                            d.help("remove `pub`");
                            self.errors.push(d);
                        }
                    }
                    for m in &imp.methods {
                        if let Some(s) = &m.pub_span {
                            let mut d = Diag::new(s.clone(), "methods of a trait are public with the trait; `pub` is not written here");
                            d.help("remove `pub`");
                            self.errors.push(d);
                        }
                    }
                }
            }
            out.aliases.extend(p.aliases);
            out.structs.extend(p.structs);
            out.enums.extend(p.enums);
            out.impls.extend(p.impls);
            out.traits.extend(p.traits);
            out.funcs.extend(p.funcs);
            out.lifetimes.extend(p.lifetimes);
            out.asks_traits.extend(p.asks_traits);
            out.globals.extend(p.globals);
            out.global_asm.extend(p.global_asm);
        }
        if !self.errors.is_empty() && !self.loose() {
            return Err(std::mem::take(&mut self.errors));
        }
        crate::trait_defaults::apply(&mut out);
        if self.loose() {
            let here = complete::with(|s| s.module.clone()).unwrap_or_default();
            let module = |n: &str| table.get(n).map(|t| t.module.clone());
            let of_impls = out.impls.iter().flat_map(|i| i.consts.iter().map(|c| (i.target.0.clone(), c.name.clone(), i.trait_name.is_some() || c.pub_span.is_some() || module(&i.target.0).is_none_or(|m| m == here))));
            let of_traits = out.traits.iter().flat_map(|t| t.consts.iter().map(|c| (t.name.0.clone(), c.name.clone(), true)));
            let consts = of_impls.chain(of_traits).collect();
            complete::with(|s| s.consts = consts);
        }
        let errors = crate::assoc_consts::apply(&mut out);
        if !errors.is_empty() && !self.loose() {
            return Err(errors);
        }
        out.same_names = crate::same_names::apply(&mut out);
        // `#[trackCaller]` on a method of a trait holds for every impl of it (as in Rust).
        let tracked: HashSet<(String, String)> = out.traits.iter().flat_map(|t| t.methods.iter().filter(|m| m.func.track_caller).map(|m| (t.name.0.clone(), m.func.name.0.clone()))).collect();
        for imp in &mut out.impls {
            let Some((tr, _)) = &imp.trait_name else { continue };
            for m in &mut imp.methods {
                m.func.track_caller |= tracked.contains(&(tr.clone(), crate::ast::base_method_name(&m.func.name.0).to_string()));
            }
        }
        Ok(out)
    }

    fn check_item(&mut self, table: &HashMap<String, ItemInfo>, full: &str, span: &Span, here: &str) {
        if let Some(d) = item_error(table, full, span, here, &self.files, &self.by_module) {
            self.errors.push(d);
        }
    }
}

/// Parses the files (each with its number, tokens, end and known names), several at a time.
/// The results are in the order of the files.
#[allow(clippy::type_complexity)]
fn parse_all<R: Send>(files: Vec<(usize, Vec<(Token, Span)>, usize, ExtraNames)>, parse: &(dyn Fn(usize, Vec<(Token, Span)>, usize, &ExtraNames) -> R + Sync)) -> Vec<(usize, R)> {
    use std::sync::Mutex;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(files.len());
    let mut order: Vec<usize> = files.iter().map(|f| f.0).collect();
    order.sort();
    // The largest files are taken first (from the end), so that no thread is left alone with one.
    let mut files = files;
    files.sort_by_key(|f| f.1.len());
    let todo = Mutex::new(files);
    let done = Mutex::new(HashMap::default());
    let work = || loop {
        let Some((i, tokens, end, extra)) = todo.lock().unwrap().pop() else { break };
        let parsed = parse(i, tokens, end, &extra);
        done.lock().unwrap().insert(i, parsed);
    };
    std::thread::scope(|s| {
        for _ in 1..workers {
            // (Without the thread the others do its work.)
            let _ = std::thread::Builder::new().stack_size(PARSER_STACK).spawn_scoped(s, work);
        }
        work();
    });
    let mut done = done.into_inner().unwrap();
    order.into_iter().filter_map(|i| Some((i, done.remove(&i)?))).collect()
}

/// Like the main thread has; the parser takes more by itself when it needs it.
const PARSER_STACK: usize = 8 << 20;

fn file_name(files: &[SourceFile], by_module: &HashMap<String, usize>, module: &str) -> String {
    by_module
        .get(module)
        .map(|&i| files[i].name.clone())
        .unwrap_or_else(|| format!("{}.fl", module.replace("::", "/")))
}

/// The error for using the item `full` (`std.math.max`) from module `here`, if any.
fn item_error(
    table: &HashMap<String, ItemInfo>,
    full: &str,
    span: &Span,
    here: &str,
    files: &[SourceFile],
    by_module: &HashMap<String, usize>,
) -> Option<Diag> {
    let (module, name) = full.rsplit_once("::")?;
    match table.get(full) {
        Some(info) if info.is_pub || info.module == here => None,
        Some(info) => {
            let mut d = Diag::new(span.clone(), format!("{} `{name}` is private in module `{module}`", info.kind.word()));
            d.label("not marked `pub`");
            d.help(format!(
                "write `pub` before its declaration in `{}` to use it in other files",
                file_name(files, by_module, module)
            ));
            Some(d)
        }
        None if module.starts_with("c::") => {
            // A module made from a C header: say why a name was not imported.
            let file = by_module.get(module).map(|&f| &files[f]);
            let why = file.and_then(|f| f.src.lines().find_map(|l| l.strip_prefix(&format!("// skipped: {name}: ")).map(str::to_string)));
            let shown = file.map(|f| f.name.clone()).unwrap_or_default();
            Some(match why {
                Some(why) => {
                    let mut d = Diag::new(span.clone(), format!("`{name}` of the C header was not imported"));
                    d.label(why);
                    d.help(format!("declare it yourself with `extern \"C\"` if a simpler form works for you; `{shown}` lists what was imported"));
                    d
                }
                None => {
                    let mut d = Diag::new(span.clone(), format!("the C header has no `{name}`"));
                    d.help(format!("`{shown}` lists what was imported from it"));
                    d
                }
            })
        }
        None => {
            let mut public: Vec<&str> = table
                .iter()
                .filter(|(k, v)| v.is_pub && k.rsplit_once("::").is_some_and(|(m, _)| m == module))
                .map(|(k, _)| k.rsplit_once("::").unwrap().1)
                .collect();
            public.sort();
            let mut d = Diag::new(span.clone(), format!("module `{module}` has no `{name}`"));
            if public.is_empty() {
                d.help(format!("`{}` has no `pub` items", file_name(files, by_module, module)));
            } else {
                d.help(format!("it has: {}", public.join(", ")));
            }
            Some(d)
        }
    }
}

fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_string()
    } else {
        format!("{module}::{name}")
    }
}

fn shift_diag(d: &mut Diag, base: usize) {
    d.span = d.span.start + base..d.span.end + base;
    for (s, _) in &mut d.notes {
        *s = s.start + base..s.end + base;
    }
}

/// Top-level names declared in a file.
fn item_names(p: &Program) -> Vec<(String, Kind)> {
    let mut v = Vec::new();
    v.extend(p.aliases.iter().map(|a| (a.name.0.clone(), Kind::Alias)));
    v.extend(p.structs.iter().map(|a| (a.name.0.clone(), Kind::Struct)));
    v.extend(p.enums.iter().map(|a| (a.name.0.clone(), Kind::Enum)));
    v.extend(p.traits.iter().map(|a| (a.name.0.clone(), Kind::Trait)));
    v.extend(p.funcs.iter().map(|a| (a.name.0.clone(), Kind::Func)));
    v.extend(p.globals.iter().map(|a| (a.name.0.clone(), Kind::Global)));
    v
}

/// Reads one `use` declaration (its tokens without the final `;`).
fn parse_use(t: &[(Token, Span)], after: Option<&(Token, Span)>) -> Result<UseDecl, Diag> {
    let span = t[0].1.start..t.last().unwrap().1.end;
    let fail = |at: &Span, what: &str| {
        let mut d = Diag::new(at.clone(), format!("expected {what} in `use`"));
        d.help("write e.g. `use physics;`, `use std::math::max;`, `use std::math::{min, max};` or `use std::math as m;`");
        d
    };
    let ident = |i: usize| match t.get(i) {
        Some((Token::Ident(n), s)) => Some((n.clone(), s.clone())),
        _ => None,
    };
    // `use std.math;` – the old separator.
    if let Some((_, at)) = t.iter().find(|(tok, _)| *tok == Token::Dot) {
        let text: String = t
            .iter()
            .map(|(tok, _)| match tok {
                Token::Ident(n) => n.clone(),
                Token::Dot | Token::ColonColon => "::".to_string(),
                Token::Comma => ", ".to_string(),
                Token::As => " as ".to_string(),
                Token::Use => "use ".to_string(),
                Token::LBrace => "{".to_string(),
                Token::RBrace => "}".to_string(),
                other => other.to_string().trim_matches('`').to_string(),
            })
            .collect();
        let mut d = Diag::new(at.clone(), "Flint uses `::` between modules (`.` is for values)");
        d.help(format!("write `{text};`"));
        return Err(d);
    }
    // `use c "zlib.h";` / `use c "zlib.h" as z;`
    if let (Some((Token::Ident(c), _)), Some((Token::Str(h), hs))) = (t.get(1), t.get(2)) {
        if c == "c" {
            let stem: String = Path::new(h).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            let mut alias = None;
            let mut i = 3;
            if matches!(t.get(i), Some((Token::As, _))) {
                let Some(a) = ident(i + 1) else {
                    return Err(fail(&t[i].1, "a name after `as`"));
                };
                alias = Some(a);
                i += 2;
            }
            if i < t.len() {
                return Err(fail(&t[i].1, "`;` or `as`"));
            }
            if !matches!(after, Some((Token::Semi, _))) {
                let at = t.last().unwrap().1.end..t.last().unwrap().1.end;
                let mut d = Diag::new(at, "missing `;` after `use`");
                d.help("end the declaration with `;`");
                return Err(d);
            }
            if alias.is_none() && (stem.is_empty() || stem.as_bytes()[0].is_ascii_digit()) {
                let mut d = Diag::new(hs.clone(), format!("`{h}` does not make a usable name"));
                d.help(format!("give it a name: `use c \"{h}\" as lib;`"));
                return Err(d);
            }
            return Ok(UseDecl { path: vec![(stem, hs.clone())], items: None, alias, span, c_header: Some((h.clone(), hs.clone())), is_pub: false, glob: false });
        }
    }
    let mut i = 1;
    let mut path = Vec::new();
    let mut items = None;
    let mut glob = false;
    loop {
        // `use std::core::*;`
        if !path.is_empty() && matches!(t.get(i), Some((Token::Star, _))) {
            glob = true;
            i += 1;
            break;
        }
        let Some(id) = ident(i) else {
            return Err(fail(t.get(i).map(|x| &x.1).unwrap_or(&t[i - 1].1), "a name"));
        };
        path.push(id);
        i += 1;
        if !matches!(t.get(i), Some((Token::ColonColon, _))) {
            break;
        }
        i += 1;
        if matches!(t.get(i), Some((Token::LBrace, _))) {
            i += 1;
            let mut list = Vec::new();
            loop {
                if matches!(t.get(i), Some((Token::RBrace, _))) {
                    i += 1;
                    break;
                }
                let Some(name) = ident(i) else {
                    return Err(fail(t.get(i).map(|x| &x.1).unwrap_or(&t[i - 1].1), "a name or `}`"));
                };
                i += 1;
                let mut alias = None;
                if matches!(t.get(i), Some((Token::As, _))) {
                    let Some(a) = ident(i + 1) else {
                        return Err(fail(&t[i].1, "a name after `as`"));
                    };
                    alias = Some(a);
                    i += 2;
                }
                list.push((name, alias));
                match t.get(i) {
                    Some((Token::Comma, _)) => i += 1,
                    Some((Token::RBrace, _)) => {}
                    other => return Err(fail(other.map(|x| &x.1).unwrap_or(&t[i - 1].1), "`,` or `}`")),
                }
            }
            if list.is_empty() {
                return Err(fail(&t[i - 1].1, "at least one name inside `{ }`"));
            }
            items = Some(list);
            break;
        }
    }
    let mut alias = None;
    if matches!(t.get(i), Some((Token::As, _))) {
        if items.is_some() {
            let mut d = Diag::new(t[i].1.clone(), "`as` after `{ }` is not allowed");
            d.help("rename single names inside the braces: `use std::math::{max as maxOf};`");
            return Err(d);
        }
        let Some(a) = ident(i + 1) else {
            return Err(fail(&t[i].1, "a name after `as`"));
        };
        alias = Some(a);
        i += 2;
    }
    if i < t.len() {
        return Err(fail(&t[i].1, "`;`"));
    }
    if !matches!(after, Some((Token::Semi, _))) {
        let at = t.last().unwrap().1.end..t.last().unwrap().1.end;
        let mut d = Diag::new(at, "missing `;` after `use`");
        d.help("end the declaration with `;`");
        return Err(d);
    }
    Ok(UseDecl { path, items, alias, span, c_header: None, is_pub: false, glob })
}

/// Joins `m :: name` into one name `std::math::name` when `m` names a module in this file.
/// The old `m.name` is joined too, with an error that explains `::`. `used` gets the names
/// of the modules, but not those written only at the places `unused`.
fn merge_paths(tokens: Vec<(Token, Span)>, aliases: &HashMap<String, (String, Span)>, unused: &[Span], used: &mut HashSet<String>, errors: &mut Vec<Diag>) -> Vec<(Token, Span)> {
    if aliases.is_empty() {
        return tokens;
    }
    let mut out: Vec<(Token, Span)> = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if let (Token::Ident(a), span) = &tokens[i] {
            let after_dot = matches!(out.last(), Some((Token::Dot | Token::ColonColon, _)));
            // `fs::copy`: a function may be called `copy`, though it is a keyword
            let next = match tokens.get(i + 2) {
                Some((Token::Copy, s)) => Some((Token::Ident("copy".to_string()), s.clone())),
                other => other.cloned(),
            };
            if let (Some((module, _)), false, Some((sep @ (Token::Dot | Token::ColonColon), sep_span)), Some((Token::Ident(b), bspan))) =
                (aliases.get(a), after_dot, tokens.get(i + 1), next.as_ref())
            {
                if *sep == Token::Dot {
                    let mut d = Diag::new(sep_span.clone(), "Flint uses `::` between modules (`.` is for values)");
                    d.help(format!("write `{a}::{b}`"));
                    errors.push(d);
                }
                if !unused.iter().any(|u| u.contains(&span.start)) {
                    used.insert(a.clone());
                }
                out.push((Token::Ident(format!("{module}::{b}")), span.start..bspan.end));
                i += 3;
                continue;
            }
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

// ----- renaming ----------------------------------------------------------------

/// Ends the name of a type parameter that had to be renamed. It counts as a
/// letter, so the name stays one word, but no program writes it.
const PARAM_MARK: char = '\u{2B9}';

/// Gives every use of a top-level name its full name (`std.math.max`) and
/// checks that names from other modules are `pub`.
/// Keeps the conditions of contracts as they are written, for messages.
fn contract_texts(p: &mut Program, file: &SourceFile) {
    let text = |c: &Spanned<Expr>| {
        let at = c.1.start.saturating_sub(file.base)..c.1.end.saturating_sub(file.base);
        file.src.get(at).unwrap_or("...").split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let methods = p.impls.iter_mut().flat_map(|i| i.methods.iter_mut().map(|m| &mut m.func));
    for f in p.funcs.iter_mut().chain(methods) {
        f.contracts.req_text = f.contracts.req.iter().map(text).collect();
        f.contracts.ens_text = f.contracts.ens.iter().map(text).collect();
    }
}

/// `*this` in a method with `&this`: `this`, which stands for the value everywhere.
fn deref_this(e: &mut Spanned<Expr>) {
    match &mut e.0 {
        Expr::Deref(x) if matches!(&x.0, Expr::Var(n) if n == "this") => e.0 = Expr::Var("this".to_string()),
        Expr::MutOf(x) => {
            deref_this(x);
            if let Some(p) = crate::ast::expr_to_place(x).filter(|p| p.root.0 == "this") {
                e.0 = Expr::MutRef(p);
            }
        }
        Expr::DerefIncDec { target, increment, prefix } => {
            deref_this(target);
            if let Some(place) = crate::ast::expr_to_place(target).filter(|p| p.root.0 == "this") {
                e.0 = Expr::IncDec { place, increment: *increment, prefix: *prefix };
            }
        }
        // (the place in `(*this).x` as a whole, for `mut` and `++` around it)
        Expr::Field { base, .. } | Expr::Index { base, .. } => deref_this(base),
        _ => {}
    }
}

/// A name that hides the top-level names.
#[derive(Clone)]
struct Local {
    /// The name in the merged program.
    name: String,
    what: What,
}

#[derive(Clone)]
enum What {
    Var,
    /// A type parameter or an associated type.
    Type,
    /// A function written in this block, or (seen from inside such a function) a `const`
    /// of a function around it (its place).
    Item(Option<(usize, usize)>),
    /// A `const` of a function body, with its declaration; `false` above its statement,
    /// where only functions written in the block see it.
    Const(Rc<(Spanned<TypeExpr>, Spanned<String>, Spanned<Expr>)>, bool),
    /// Seen from inside a function: something of the function around it.
    Outside(Outside),
}

#[derive(Clone, Copy)]
enum Outside {
    Var,
    Type,
    Const,
    This,
    SelfType,
}

struct InnerFn {
    name: String,
    func: Option<Func>,
    const_uses: Vec<(usize, usize)>,
}

struct InnerConst {
    name: String,
    /// `None` while its value is walked.
    decl: Option<GlobalDecl>,
    /// Its value needs something that only the function around it has.
    failed: bool,
    const_uses: Vec<(usize, usize)>,
}

struct Renamer<'a> {
    /// The traits that `if const (T : Trait)` asks for.
    asks_traits: std::collections::BTreeSet<String>,
    reexports: &'a HashMap<String, String>,
    module: String,
    /// Short name → full name (items of this file, names brought in by `use`).
    names: HashMap<String, String>,
    /// Module names of this file (`m` → `std.math`).
    aliases: HashMap<String, String>,
    table: &'a HashMap<String, ItemInfo>,
    /// Local variables and type parameters (they hide top-level names), with
    /// the name each one gets (see `generics`).
    scopes: Vec<HashMap<String, Local>>,
    /// Functions written inside functions, by the place of the name (see `inner_fn`).
    inner_fns: BTreeMap<(usize, usize), InnerFn>,
    /// The `const`s of function bodies, as functions inside those bodies see them.
    inner_consts: BTreeMap<(usize, usize), InnerConst>,
    /// Which of `inner_consts` the code being walked uses.
    const_uses: Vec<(usize, usize)>,
    /// The items of the main file, whose names stay as written; `true` for a
    /// type or a trait, `false` for a function or a global.
    main_items: &'a HashMap<String, bool>,
    errors: Vec<Diag>,
    files: &'a [SourceFile],
    by_module: &'a HashMap<String, usize>,
    /// The names of the file that the code uses.
    written: Written,
    /// For each function being walked: whether it returns a borrow for
    /// changing (`mut T fn`), so `return x;` lends `x` with `mut`.
    ret_mut: Vec<bool>,
    /// Whether `this` of the method being walked is a `&T` (`&this`), so `*this` is its value.
    this_amp: bool,
    /// Lifetimes taken off the types (`string<'a>`), by the place of the type.
    lifetimes: HashMap<(usize, usize), crate::ast::LtNote>,
    /// In the plain declaration of `trait Add<T = List<Self>>`: the type a
    /// parameter stands for, by the name the parameter gets there.
    stand_ins: HashMap<String, TypeExpr>,
}

impl Renamer<'_> {
    /// The name of a local variable or a type parameter in the merged program.
    fn local(&self, n: &str) -> Option<&String> {
        self.find_local(n).map(|l| &l.name)
    }

    fn find_local(&self, n: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|s| s.get(n).filter(|l| !matches!(l.what, What::Const(_, false))))
    }

    /// Hides the name `n` as `what`.
    fn hide(&mut self, n: &str, name: &str, what: What) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(n.to_string(), Local { name: name.to_string(), what });
        }
    }

    /// A use of the local `n` (or of the type `n` in `n::Item`): notes the `const`s used and
    /// reports what a function written inside another one does not see. Gives its name.
    fn use_local(&mut self, n: &str, span: &Span) -> Option<String> {
        let l = self.find_local(n)?.clone();
        match l.what {
            What::Item(Some(at)) => self.const_uses.push(at),
            What::Outside(o) => {
                let (msg, help) = match o {
                    Outside::Var => (
                        format!("`{n}` is a variable of the function around this one, and a function does not see it"),
                        format!("give it to the function as a parameter, or use a closure, which sees the variables around it: `add := i32 fn(i32 x) => x + {n};`"),
                    ),
                    Outside::Type => (
                        format!("`{n}` is a type parameter of the code around this function, and the function does not see it"),
                        "give the function its own type parameter: `T fn name<T>(T x)`".to_string(),
                    ),
                    Outside::Const => (
                        format!("the value of the constant `{n}` needs something that only the function around has, so this function does not see it"),
                        "give it to the function as a parameter".to_string(),
                    ),
                    Outside::This => (
                        "a function written inside another one does not see `this`".to_string(),
                        "give it what it needs as a parameter, or use a closure, which sees `this`".to_string(),
                    ),
                    Outside::SelfType => (
                        "a function written inside another one does not know `Self`".to_string(),
                        "write the name of the type".to_string(),
                    ),
                };
                let mut d = Diag::new(span.clone(), msg);
                d.help(help);
                self.errors.push(d);
            }
            _ => {}
        }
        Some(l.name)
    }

    /// The scope around a function written inside another one: like in Rust it sees the
    /// functions and constants of the blocks around it, but no variables or type parameters.
    /// `depth`: how many of the scopes are around it.
    fn scope_inside(&mut self, depth: usize) -> HashMap<String, Local> {
        let mut out: HashMap<String, Local> = HashMap::default();
        for (n, o) in [("this", Outside::This), ("Self", Outside::SelfType)] {
            out.insert(n.to_string(), Local { name: n.to_string(), what: What::Outside(o) });
        }
        for i in 0..depth {
            for (n, l) in self.scopes[i].clone() {
                let l = match l.what {
                    What::Var => Local { name: l.name, what: What::Outside(Outside::Var) },
                    What::Type => Local { name: l.name, what: What::Outside(Outside::Type) },
                    What::Item(_) | What::Outside(_) => l,
                    What::Const(c, _) => self.inner_const(&c, i + 1),
                };
                out.insert(n, l);
            }
        }
        out
    }

    /// A `const` of a function body as a function inside that body sees it: a constant of
    /// the module with a name of its own.
    fn inner_const(&mut self, c: &(Spanned<TypeExpr>, Spanned<String>, Spanned<Expr>), depth: usize) -> Local {
        let (ty, name, value) = c;
        let at = (name.1.start, name.1.end);
        if !self.inner_consts.contains_key(&at) {
            let full = self.inner_name(&name.0);
            // (known already while its value is walked, which may lead back to it)
            self.inner_consts.insert(at, InnerConst { name: full.clone(), decl: None, failed: false, const_uses: Vec::new() });
            let (mut ty, mut value) = (ty.clone(), value.clone());
            let inside = self.scope_inside(depth);
            let scopes = std::mem::replace(&mut self.scopes, vec![inside]);
            let uses = std::mem::take(&mut self.const_uses);
            let this_amp = std::mem::replace(&mut self.this_amp, false);
            let errors = self.errors.len();
            self.ty(&mut ty);
            self.expr(&mut value);
            let ok = self.errors.len() == errors;
            // (its own statement reports them)
            self.errors.truncate(errors);
            self.this_amp = this_amp;
            self.scopes = scopes;
            let const_uses = std::mem::replace(&mut self.const_uses, uses);
            let decl = GlobalDecl { kind: GlobalKind::Const, ty: Some(ty), name: (full.clone(), name.1.clone()), value: Some(value), bad: None, export: false, section: None };
            self.inner_consts.insert(at, InnerConst { name: full, decl: Some(decl), failed: !ok, const_uses });
        }
        let c = &self.inner_consts[&at];
        let what = if c.failed { What::Outside(Outside::Const) } else { What::Item(Some(at)) };
        Local { name: c.name.clone(), what }
    }

    /// A name for something made of a function body: no program can write it, and messages
    /// show it as it was written (`same_names::plain`).
    fn inner_name(&self, name: &str) -> String {
        qualify(&self.module, &format!("{name}{}{}", crate::same_names::SAME_MARK, self.inner_fns.len() + self.inner_consts.len() + 1))
    }

    /// `i32 fn fact(i32 n) { ... }` inside a function: a function of the module with a name
    /// of its own.
    fn inner_fn(&mut self, mut f: Func) {
        let inside = self.scope_inside(self.scopes.len());
        let scopes = std::mem::replace(&mut self.scopes, vec![inside]);
        let uses = std::mem::take(&mut self.const_uses);
        let ret_mut = std::mem::take(&mut self.ret_mut);
        let this_amp = std::mem::replace(&mut self.this_amp, false);
        self.func(&mut f, false);
        self.this_amp = this_amp;
        self.ret_mut = ret_mut;
        self.scopes = scopes;
        let const_uses = std::mem::replace(&mut self.const_uses, uses);
        if let Some(i) = self.inner_fns.get_mut(&(f.name.1.start, f.name.1.end)) {
            f.name.0 = i.name.clone();
            i.func = Some(f);
            i.const_uses = const_uses;
        }
    }

    /// Declares the functions of a block, which all of the block sees, and its constants,
    /// which the functions see.
    fn block_items(&mut self, b: &Block) {
        for (s, _) in b {
            if let Stmt::Const { ty, name, value } = s {
                self.hide(&name.0, &name.0, What::Const(Rc::new((ty.clone(), name.clone(), value.clone())), false));
            }
        }
        let mut first: HashMap<&str, &Span> = HashMap::default();
        for (s, _) in b {
            let Stmt::Func(f) = s else { continue };
            let (name, span) = &f.name;
            if let Some(other) = first.insert(name, span) {
                let mut d = Diag::new(span.clone(), format!("function `{name}` is defined more than once in this block"));
                d.note(other.clone(), "first defined here");
                self.errors.push(d);
            }
            let is_type = || {
                let full = self.names.get(name).cloned().unwrap_or_else(|| qualify(&self.module, name));
                self.table.get(&full).filter(|i| !matches!(i.kind, Kind::Func | Kind::Global)).map(|i| i.kind.word())
            };
            let taken = if matches!(name.as_str(), "panic" | "Ok" | "Err" | "Option" | "Result") {
                Some(format!("`{name}` is built into Flint and cannot be redefined"))
            } else if crate::types::Type::from_name(name).is_some() {
                Some(format!("`{name}` is a built-in type and cannot be used as a function name"))
            } else if let Some(m) = self.aliases.get(name) {
                Some(format!("`{name}` is the name of a module in this file (`use {m}`)"))
            } else {
                is_type().map(|k| format!("`{name}` is the name of a{} {k} and cannot be used as a function name", if k == "enum" { "n" } else { "" }))
            };
            if let Some(msg) = taken {
                let mut d = Diag::new(span.clone(), msg);
                d.help("use a different name for the function");
                self.errors.push(d);
            }
            let at = (span.start, span.end);
            if !self.inner_fns.contains_key(&at) {
                let name = self.inner_name(name);
                self.inner_fns.insert(at, InnerFn { name, func: None, const_uses: Vec::new() });
            }
            let full = self.inner_fns[&at].name.clone();
            self.hide(name, &full, What::Item(None));
        }
    }

    /// Adds what was made of function bodies to the module: the functions, and the constants they use.
    fn add_inner(&mut self, p: &mut Program) {
        let mut todo: Vec<(usize, usize)> = Vec::new();
        for (_, f) in std::mem::take(&mut self.inner_fns) {
            p.funcs.extend(f.func);
            todo.extend(f.const_uses);
        }
        let mut used = BTreeMap::new();
        while let Some(at) = todo.pop() {
            if let Some(c) = self.inner_consts.remove(&at) {
                todo.extend(c.const_uses);
                used.insert(at, c.decl);
            }
        }
        p.globals.extend(used.into_values().flatten());
    }

    fn declare(&mut self, n: &Spanned<String>) {
        if let Some(m) = self.aliases.get(&n.0) {
            let mut d = Diag::new(n.1.clone(), format!("`{}` is the name of a module in this file (`use {m}`)", n.0));
            d.help("give the variable another name, or the module another name with `as`");
            self.errors.push(d);
        }
        if let Some(Local { what: What::Item(None), .. }) = self.find_local(&n.0) {
            let mut d = Diag::new(n.1.clone(), format!("`{}` is already the name of a function", n.0));
            d.help("use a different name for the variable");
            self.errors.push(d);
        }
        self.hide(&n.0, &n.0, What::Var);
    }

    fn push(&mut self) {
        self.scopes.push(HashMap::default());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    /// The code at a place of this file, for messages.
    fn text_at(&self, at: &Span) -> String {
        let file = self.files.iter().rev().find(|f| f.base <= at.start);
        let text = file.and_then(|f| f.src.get(at.start - f.base..at.end - f.base)).unwrap_or("...");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A use of a name: a local stays, a top-level name gets its full name.
    fn name(&mut self, n: &mut String, span: &Span) {
        if n.contains("::") && self.reexports.contains_key(n.as_str()) {
            // `prelude::String` through `pub use`.
            *n = chase(self.reexports, n);
        }
        if n.contains("::") {
            // `T::Output`: an associated type of a type parameter.
            let (first, rest) = n.split_once("::").unwrap_or_default();
            if first == "Self" {
                self.use_local(first, span);
                return;
            }
            if let Some(l) = self.use_local(first, span) {
                *n = format!("{l}::{rest}");
                return;
            }
            // `Player::MAX`, `physics::Player::MAX`: a constant of a type (a length `i32[Player::MAX]`).
            if let Some((ty, last)) = n.rsplit_once("::") {
                self.written.calls.push(((span.start, span.end), last.to_string()));
                if let Some(full) = self.names.get(ty) {
                    self.written.names.insert(ty.to_string());
                    *n = format!("{full}::{last}");
                    return;
                }
                if crate::types::Type::from_name(ty).is_some() {
                    return;
                }
                if !self.table.contains_key(n.as_str()) && self.table.contains_key(ty) {
                    if let Some(d) = item_error(self.table, ty, span, &self.module, self.files, self.by_module) {
                        self.errors.push(d);
                    }
                    return;
                }
            }
            // `physics::Body`, made from `physics :: Body` by `merge_paths`.
            if let Some(d) = item_error(self.table, n, span, &self.module, self.files, self.by_module) {
                self.errors.push(d);
            }
            return;
        }
        if let Some(l) = self.use_local(n, span) {
            *n = l;
            return;
        }
        if let Some(full) = self.names.get(n.as_str()) {
            self.written.names.insert(std::mem::replace(n, full.clone()));
        }
    }

    /// The name of a method or of a function of a type.
    fn call(&mut self, method: &Spanned<String>) {
        self.written.calls.push(((method.1.start, method.1.end), method.0.clone()));
    }

    /// The name of a top-level declaration of this file.
    fn decl(&mut self, n: &mut String) {
        if !self.module.is_empty() {
            *n = qualify(&self.module, n);
        }
    }

    /// Declares type parameters. The items of the main file have no module in
    /// front, so a parameter `T` of another file (`std::heap::List<T>`) gets
    /// another name (`Tʹ`, see `PARAM_MARK`) when the main file has an
    /// item `T`: they have nothing in common. A function or a global of the
    /// main file is no type either, so there `T` may be a parameter too.
    fn generics(&mut self, g: &mut [GenericParam]) {
        for p in g {
            let written = p.name.0.clone();
            if self.main_items.get(&written).is_some_and(|is_type| !self.module.is_empty() || !is_type) {
                p.name.0.push(PARAM_MARK);
            }
            self.hide(&written, &p.name.0, What::Type);
        }
    }

    /// The associated types of a trait hide the names of the file inside it.
    fn assoc_names(&mut self, assoc: &[Spanned<String>]) {
        for a in assoc {
            self.hide(&a.0, &a.0, What::Type);
        }
    }

    /// The constants of an `impl` or a trait.
    fn consts(&mut self, consts: &mut [crate::ast::AssocConst]) {
        for c in consts {
            self.ty(&mut c.ty);
            if let Some(v) = &mut c.value {
                self.expr(v);
            }
        }
    }

    fn wheres(&mut self, w: &mut [WhereClause]) {
        for c in w {
            // `T`, `T::Item`
            let (first, rest) = c.param.0.split_at(c.param.0.find("::").unwrap_or(c.param.0.len()));
            if let Some(l) = self.local(first) {
                c.param.0 = format!("{l}{rest}");
            }
            // (a trait is never a type parameter: `type Error : Error;`)
            let scopes = std::mem::take(&mut self.scopes);
            for t in c.traits.iter_mut().filter(|t| t.0 != crate::types::STATIC) {
                self.name(&mut t.0, &t.1);
            }
            self.scopes = scopes;
            for args in &mut c.trait_args {
                args.iter_mut().for_each(|a| self.ty(a));
            }
            for (_, t) in c.assoc.iter_mut().flatten() {
                self.ty(t);
            }
        }
    }

    fn program(&mut self, p: &mut Program) {
        let mut plain_traits: Vec<TraitDecl> = Vec::new();
        for a in &mut p.aliases {
            self.decl(&mut a.name.0);
            self.ty(&mut a.target);
        }
        for s in &mut p.structs {
            self.decl(&mut s.name.0);
            self.push();
            self.generics(&mut s.generics);
            self.wheres(&mut s.wheres);
            for f in &mut s.fields {
                self.ty(&mut f.ty);
            }
            self.pop();
        }
        for e in &mut p.enums {
            self.decl(&mut e.name.0);
            self.push();
            self.generics(&mut e.generics);
            self.wheres(&mut e.wheres);
            for v in &mut e.variants {
                match &mut v.data {
                    VariantData::None => {}
                    VariantData::Tuple(ts) => ts.iter_mut().for_each(|t| self.ty(t)),
                    VariantData::Named(fs) => fs.iter_mut().for_each(|f| self.ty(&mut f.ty)),
                }
            }
            self.pop();
        }
        // `trait Equatable<T = Self>`: one declaration with the defaults in the
        // place of the parameters and one with the parameters (see trait_defaults.rs).
        let all_default = |t: &TraitDecl| !t.generics.is_empty() && t.generics.iter().all(|g| g.default.is_some());
        let plain: Vec<TraitDecl> = p.traits.iter().filter(|t| all_default(t)).cloned().collect();
        let errors = self.errors.len();
        for mut t in plain {
            self.decl(&mut t.name.0);
            for s in &mut t.supers {
                self.name(&mut s.0, &s.1);
            }
            self.push();
            for g in std::mem::take(&mut t.generics) {
                let Some(mut d) = g.default else { continue };
                self.ty(&mut d);
                let name = match d.0 {
                    TypeExpr::Named { name, .. } => name,
                    other => {
                        let name = format!("{}{}", g.name.0, crate::types::TRAIT_MARK);
                        self.stand_ins.insert(name.clone(), other);
                        name
                    }
                };
                self.hide(&g.name.0, &name, What::Type);
            }
            self.assoc_names(&t.assoc);
            self.wheres(&mut t.assoc_bounds);
            self.consts(&mut t.consts);
            for m in &mut t.methods {
                self.func(&mut m.func, false);
            }
            self.pop();
            self.stand_ins.clear();
            plain_traits.push(t);
        }
        // (the other declaration reports them)
        self.errors.truncate(errors);
        for t in &mut p.traits {
            let marked = all_default(t);
            self.decl(&mut t.name.0);
            if marked {
                t.name.0.push(crate::types::TRAIT_MARK);
            }
            for s in &mut t.supers {
                self.name(&mut s.0, &s.1);
            }
            self.push();
            self.generics(&mut t.generics);
            for g in &mut t.generics {
                if let Some(d) = &mut g.default {
                    self.ty(d);
                }
            }
            self.assoc_names(&t.assoc);
            self.wheres(&mut t.assoc_bounds);
            self.consts(&mut t.consts);
            for m in &mut t.methods {
                self.func(&mut m.func, false);
            }
            self.pop();
        }
        p.traits.append(&mut plain_traits);
        for imp in &mut p.impls {
            self.push();
            self.generics(&mut imp.generics);
            if let Some(t) = &mut imp.trait_name {
                self.name(&mut t.0, &t.1);
            }
            if let Some(t) = &mut imp.target_tuple {
                // `impl MyTrait for (Point, i32)`: the parts may be types of the program.
                self.ty(t);
                imp.target.0 = crate::ast::type_expr_text(&t.0);
            } else if let Some((elem, len)) = imp.target.0.strip_suffix(']').and_then(|t| t.split_once('[')).filter(|(_, l)| !l.is_empty()) {
                // `impl<T, usize N> ... for T[N]`: the element may be a type of the program too.
                let (mut e, len) = (elem.to_string(), self.local(len).cloned().unwrap_or(len.to_string()));
                self.name(&mut e, &imp.target.1);
                imp.target.0 = format!("{e}[{len}]");
            } else if let Some(elem) = imp.target.0.strip_suffix("[]") {
                // `impl MyTrait for Point[]`: the element's full name.
                let mut e = elem.to_string();
                self.name(&mut e, &imp.target.1);
                imp.target.0 = format!("{e}[]");
            } else {
                self.name(&mut imp.target.0, &imp.target.1);
            }
            for a in &mut imp.target_args {
                self.ty(a);
            }
            for a in &mut imp.trait_args {
                self.ty(a);
            }
            // `index[Range]`, `add[Duration]`: methods of an impl of a generic
            // trait are named after its arguments, with their full names now.
            if let (Some(t), Some(key)) = (&imp.trait_name, imp.trait_args.first()) {
                let indexer = t.0 == "std::core::Index" || t.0 == "std::core::IndexMut";
                for m in &mut imp.methods {
                    let base = crate::ast::base_method_name(&m.func.name.0).to_string();
                    if !m.func.name.0.contains('[') {
                        continue;
                    }
                    if indexer && (base == "index" || base == "indexMut") {
                        m.func.name.0 = crate::ast::indexer_name(&base, &key.0);
                    } else if !indexer {
                        m.func.name.0 = crate::ast::variant_name(&base, &imp.trait_args);
                    }
                }
            }
            for (_, a) in &mut imp.assoc {
                self.ty(a);
            }
            self.wheres(&mut imp.wheres);
            self.consts(&mut imp.consts);
            for m in &mut imp.methods {
                self.func(&mut m.func, false);
            }
            self.pop();
        }
        for g in &mut p.globals {
            self.decl(&mut g.name.0);
            if let Some(t) = &mut g.ty {
                self.ty(t);
            }
            if let Some(v) = &mut g.value {
                self.expr(v);
            }
        }
        for f in &mut p.funcs {
            self.func(f, true);
        }
        self.add_inner(p);
        // `pub` names stay as written: the loader looks them up by short name.
    }

    fn func(&mut self, f: &mut Func, top: bool) {
        if top {
            self.decl(&mut f.name.0);
        }
        self.push();
        self.generics(&mut f.generics);
        self.wheres(&mut f.wheres);
        self.ty(&mut f.ret);
        for p in &mut f.params {
            self.ty(&mut p.ty);
        }
        for p in &f.params {
            self.declare(&p.name);
        }
        let mark = match &f.ret.0 {
            TypeExpr::Named { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Array { mark, .. } => *mark,
            _ => Mode::Read,
        };
        self.ret_mut.push(mark == Mode::Mut);
        // (a lambda sees the `this` of its method)
        let outer = self.this_amp;
        self.this_amp |= f.this_amp;
        f.contracts.req.iter_mut().for_each(|c| self.expr(c));
        self.push();
        self.hide(RESULT, RESULT, What::Var);
        f.contracts.ens.iter_mut().for_each(|c| self.expr(c));
        self.pop();
        self.block(&mut f.body);
        self.this_amp = outer;
        self.ret_mut.pop();
        self.pop();
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        if let TypeExpr::Lifetime { names, inner } = &mut t.0 {
            let names = std::mem::take(names);
            let mut inner = std::mem::replace(&mut **inner, (TypeExpr::Named { name: String::new(), mark: Mode::Read, legacy: None }, 0..0));
            self.ty(&mut inner);
            let on = match &inner.0 {
                TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. } => Some(name.clone()),
                _ => None,
            };
            self.lifetimes.insert((inner.1.start, inner.1.end), crate::ast::LtNote { names, on });
            *t = inner;
            return;
        }
        let span = t.1.clone();
        match &mut t.0 {
            TypeExpr::Named { name, mark, .. } => {
                self.name(name, &span);
                if let Some(mut other) = self.stand_ins.get(name).cloned() {
                    match &mut other {
                        TypeExpr::Named { mark: m, .. } | TypeExpr::Tuple { mark: m, .. } | TypeExpr::Generic { mark: m, .. } | TypeExpr::Array { mark: m, .. } | TypeExpr::Ptr { mark: m, .. } => *m = *mark,
                        TypeExpr::Func { .. } | TypeExpr::Lifetime { .. } | TypeExpr::Value { .. } => {}
                    }
                    t.0 = other;
                }
            }
            TypeExpr::Value { text, calc } => {
                *text = self.text_at(&calc.1);
                self.expr(calc);
            }
            TypeExpr::Tuple { elems, .. } => elems.iter_mut().for_each(|e| self.ty(e)),
            TypeExpr::Generic { name, args, .. } => {
                self.name(name, &span);
                args.iter_mut().for_each(|e| self.ty(e));
            }
            TypeExpr::Array { elem, len, calc, .. } => {
                self.ty(elem);
                if let (Some(l), Some(c)) = (&mut *len, calc) {
                    l.0 = self.text_at(&c.1);
                    self.expr(c);
                } else if let Some(l) = len {
                    if !l.0.starts_with(|c: char| c.is_ascii_digit()) {
                        let s = l.1.clone();
                        if let Some((of, tr)) = l.0.split_once(crate::same_names::SAME_MARK) {
                            // `i32[(Jan as Doctor)::SLOTS]`
                            let (tr, c) = tr.rsplit_once("::").unwrap_or((tr, ""));
                            let (mut of, mut tr, c) = (of.to_string(), tr.to_string(), c.to_string());
                            self.name(&mut of, &s);
                            self.name(&mut tr, &s);
                            l.0 = format!("{of}{}{tr}::{c}", crate::same_names::SAME_MARK);
                        } else {
                            self.name(&mut l.0, &s);
                        }
                    }
                }
            }
            TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => self.ty(elem),
            TypeExpr::Func { ret, params, .. } => {
                self.ty(ret);
                params.iter_mut().for_each(|p| self.ty(&mut p.1));
            }
        }
    }

    fn block(&mut self, b: &mut Block) {
        self.push();
        self.block_items(b);
        self.push();
        for s in b.iter_mut() {
            self.stmt(s);
        }
        self.pop();
        self.pop();
        b.retain(|s| !matches!(s.0, Stmt::Func(_)));
    }

    fn place(&mut self, p: &mut Place) {
        let span = p.root.1.clone();
        self.name(&mut p.root.0, &span);
        for seg in &mut p.path {
            if let Seg::Index(i, _) = seg {
                self.expr(i);
            }
        }
    }

    fn stmt(&mut self, s: &mut Spanned<Stmt>) {
        match &mut s.0 {
            Stmt::Let { ty, name, value, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(value);
                self.declare(name);
            }
            Stmt::LetTuple { names, value } => {
                self.expr(value);
                for (_, n) in names.iter() {
                    if n.0 != "_" {
                        self.declare(n);
                    }
                }
            }
            Stmt::Match { value, arms } => {
                self.expr(value);
                self.arms(arms);
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    self.expr(&mut o.value);
                    if let Some(p) = &mut o.place {
                        self.place(p);
                    }
                }
            }
            Stmt::Assign { target, value } => {
                self.place(target);
                self.expr(value);
            }
            Stmt::If { cond, then_block, else_block } => {
                self.expr(cond);
                self.block(then_block);
                if let Some(b) = else_block {
                    self.block(b);
                }
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.block(body);
                self.expr(cond);
            }
            Stmt::For { init, cond, step, body } => {
                self.push();
                for s in init {
                    self.stmt(s);
                }
                if let Some(c) = cond {
                    self.expr(c);
                }
                for s in step {
                    self.stmt(s);
                }
                self.block(body);
                self.pop();
            }
            Stmt::Foreach { var, iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => self.expr(e),
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                }
                self.push();
                let v = var.clone();
                self.declare(&v);
                self.block(body);
                self.pop();
            }
            Stmt::Const { ty, name, value } => {
                let written = Rc::new((ty.clone(), name.clone(), value.clone()));
                self.ty(ty);
                self.expr(value);
                self.declare(name);
                self.hide(&name.0, &name.0, What::Const(written, true));
            }
            Stmt::Func(f) => {
                let f = (**f).clone();
                self.inner_fn(f);
            }
            Stmt::Uninit { ty, name, .. } => {
                self.ty(ty);
                let n = name.clone();
                self.declare(&n);
            }
            Stmt::Break | Stmt::Continue => {}
            Stmt::Value(e) => self.expr(e),
            Stmt::Return(v) => {
                if let Some(v) = v {
                    self.expr(v);
                    // `return this;` in a `mut T fn`: the signature already says the
                    // borrow is for changing, so it is lent like `mut this` (the
                    // marker gets the span of the value: it was not written).
                    if self.ret_mut.last() == Some(&true) {
                        lend_returned(v);
                    }
                }
            }
            Stmt::Expr(e) => self.expr(e),
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
                // `*this = x;` with `&mut this`
                if let Some(target) = crate::ast::expr_to_place(target).filter(|p| p.root.0 == "this") {
                    s.0 = Stmt::Assign { target, value: value.clone() };
                }
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
        }
    }

    fn arms(&mut self, arms: &mut [MatchArm]) {
        for arm in arms {
            for p in &mut arm.pats {
                if let Some(e) = &mut p.enum_name {
                    let sp = e.1.clone();
                    self.name(&mut e.0, &sp);
                }
            }
            self.push();
            for n in arm.names().into_iter().cloned().collect::<Vec<_>>() {
                self.declare(&n);
            }
            self.block(&mut arm.body);
            self.pop();
        }
    }

    fn expr(&mut self, e: &mut Spanned<Expr>) {
        let span = e.1.clone();
        if self.this_amp {
            deref_this(e);
        }
        match &mut e.0 {
            Expr::Spread(_) => {}
            Expr::HasTrait(w) => {
                self.wheres(std::slice::from_mut(&mut **w));
                self.asks_traits.extend(w.traits.iter().map(|t| t.0.clone()));
            }
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined => {}
            Expr::Var(n) => self.name(n, &span),
            Expr::Own(x) | Expr::MutOf(x) | Expr::Unary(_, x) | Expr::Try(x) | Expr::Deref(x) => self.expr(x),
            Expr::Legacy { inner, .. } => self.expr(inner),
            Expr::MutRef(p) => self.place(p),
            Expr::Cast { ty, inner } => {
                let s = ty.1.clone();
                self.name(&mut ty.0, &s);
                self.expr(inner);
            }
            Expr::Binary(a, _, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Tuple(xs) | Expr::Array(xs) => xs.iter_mut().for_each(|x| self.expr(x)),
            Expr::Match { value, arms } => {
                self.expr(value);
                self.arms(arms);
            }
            Expr::Ternary(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Call(f, args) => {
                self.expr(f);
                args.iter_mut().for_each(|x| self.expr(x));
            }
            Expr::Lambda(f) => self.func(f, false),
            Expr::ArrayRepeat { value, counts } => {
                self.expr(value);
                counts.iter_mut().for_each(|x| self.expr(x));
            }
            Expr::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            Expr::Slice { base, lo, hi, .. } => {
                self.expr(base);
                self.expr(lo);
                self.expr(hi);
            }
            Expr::StructLit { name, targs, fields } => {
                let s = name.1.clone();
                self.name(&mut name.0, &s);
                targs.iter_mut().for_each(|t| self.ty(t));
                fields.iter_mut().for_each(|f| self.expr(&mut f.1));
            }
            Expr::Field { base, .. } => self.expr(base),
            Expr::MethodCall { recv, method, targs, args, of, .. } => {
                self.call(method);
                self.expr(recv);
                if let Some(c) = of {
                    let s = c.name.1.clone();
                    self.name(&mut c.name.0, &s);
                    c.args.iter_mut().for_each(|t| self.ty(t));
                }
                targs.iter_mut().for_each(|t| self.ty(t));
                args.iter_mut().for_each(|x| self.expr(x));
            }
            Expr::IncDec { place, .. } => self.place(place),
            Expr::Variant { ty, variant, targs, fn_targs, args } => {
                self.call(variant);
                let s = ty.1.clone();
                self.name(&mut ty.0, &s);
                targs.iter_mut().chain(fn_targs).for_each(|t| self.ty(t));
                match args {
                    VariantArgs::None => {}
                    VariantArgs::Tuple(xs, _) => xs.iter_mut().for_each(|x| self.expr(x)),
                    VariantArgs::Named(fs) => fs.iter_mut().for_each(|f| self.expr(&mut f.1)),
                }
            }
            Expr::AddrOf { inner, .. } => self.expr(inner),
            Expr::PtrCast { ty, inner } => {
                self.ty(ty);
                self.expr(inner);
            }
            Expr::DerefIncDec { target, .. } => self.expr(target),
            Expr::Path { ty, name, targs, fn_targs } => {
                self.call(name);
                let s = ty.1.clone();
                self.name(&mut ty.0, &s);
                targs.iter_mut().chain(fn_targs).for_each(|t| self.ty(t));
            }
            Expr::GenericFn { name, targs } => {
                let s = name.1.clone();
                self.name(&mut name.0, &s);
                targs.iter_mut().for_each(|t| self.ty(t));
            }
        }
    }
}

/// `return x;` in a `mut T fn` lends `x` for changing, also in the arms of a `match`.
fn lend_returned(v: &mut Spanned<Expr>) {
    let span = v.1.clone();
    if let Expr::Match { arms, .. } = &mut v.0 {
        for arm in arms {
            if let Some((Stmt::Value(v), _)) = arm.body.last_mut() {
                lend_returned(v);
            }
        }
    } else if let Expr::Slice { mutable, .. } = &mut v.0 {
        *mutable = true;
    } else if let Some(place) = expr_to_place(v) {
        *v = (Expr::MutRef(place), span);
    } else if matches!(v.0, Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. }) {
        let inner = std::mem::replace(v, (Expr::Undefined, span.clone()));
        *v = (Expr::MutOf(Box::new(inner)), span);
    }
}
