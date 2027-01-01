//! `flint rename` (F2 in an editor): gives a name another one everywhere in the project.
//!
//! What a name refers to is known from the compiler itself (`defs.rs`), as for Go to
//! Definition. The project is every program in its folder that has the name: the main file
//! with its modules, and the files that the main file does not use (`tests/`, examples).
//!
//! Code that `#[cfg(...)]` leaves out now is a part of the program under another setting (for
//! another system, with or without the tests), so the programs are loaded under those too.
//!
//! The answer is not trusted: the changed programs are loaded and checked again, and every
//! name in them must refer to what it referred to before. So a new name that is taken, that
//! another variable hides, or that was missed somewhere is reported and nothing is changed.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ast::{Program, Span};
use crate::cfg::Setting;
use crate::defs::{self, Refs};
use crate::error::Diag;
use crate::lexer::{self, Token};
use crate::modules::{self, Project};
use crate::report::{json_range, json_str};
use crate::tables::{HashMap, HashSet};

/// A place that stays the same in every program: a file (its number in `World::known`) and
/// an offset in it.
type Key = (u32, usize);

/// Where the programs are and what is written in the files that are not saved.
pub struct World {
    /// The main file of the project, when there is one.
    pub main: Option<PathBuf>,
    pub root: PathBuf,
    pub std_dir: Option<PathBuf>,
    /// The file with the cursor.
    pub file: PathBuf,
    pub texts: Vec<(PathBuf, String)>,
    /// The files seen so far.
    pub known: RefCell<Vec<PathBuf>>,
}

/// A new text for a name.
struct Edit {
    file: u32,
    /// In the file.
    span: Span,
    text: String,
    /// `false`: the compiler does not know what the name refers to (it is in code hidden
    /// by a mistake, in a `quote`...), so a person has to decide.
    sure: bool,
}

fn plain(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).map(crate::project::plain_path).unwrap_or_else(|_| p.to_path_buf())
}

/// A program that was loaded and checked.
struct Loaded {
    entry: PathBuf,
    /// What `#[cfg(...)]` was answered for.
    setting: Setting,
    project: Project,
    refs: Refs,
    program: Program,
    /// Mistakes the checker found (the rest is known all the same).
    errors: Vec<Diag>,
    /// Each file with its first offset; `None` for code made by a `#[derive]`.
    files: Vec<(usize, Option<u32>)>,
    /// The names in each file and the `::` between them.
    words: Vec<Vec<(bool, Span)>>,
    /// `quote { }`: what its names mean is known only where the code is put.
    quotes: Vec<Span>,
    /// Every use of a name with its declaration, both as single words.
    links: Vec<(Span, Span)>,
}

impl Loaded {
    /// `skip`: the files whose uses of names do not matter (those of the standard library).
    fn new(entry: PathBuf, setting: Setting, project: Project, program: Program, number: &dyn Fn(&Path) -> u32, skip: &dyn Fn(&str) -> bool) -> Loaded {
        defs::start();
        let errors = crate::checker::check(program.clone()).err().unwrap_or_default();
        let refs = defs::collect(&program, &project);
        let files = project.files.iter().map(|f| (f.base, f.origin.is_none().then(|| number(&f.path)))).collect();
        let mut quotes = Vec::new();
        let words = project
            .files
            .iter()
            .map(|f| {
                if f.origin.is_some() || skip(&f.module) {
                    return Vec::new();
                }
                let tokens = lexer::lex_loose(&f.src);
                quotes.extend(quoted(&tokens).into_iter().map(|s| s.start + f.base..s.end + f.base));
                let word = |(t, s): (Token, Span)| match t {
                    Token::Ident(_) => Some((true, f.base + s.start..f.base + s.end)),
                    Token::ColonColon => Some((false, f.base + s.start..f.base + s.end)),
                    _ => None,
                };
                tokens.into_iter().filter_map(word).collect()
            })
            .collect();
        let mut l = Loaded { entry, setting, project, refs, program, errors, files, words, quotes, links: Vec::new() };
        l.links = l.refs.pairs.iter().filter(|(u, d)| !l.words[l.file_at(u)].is_empty() && l.key(d).is_some()).filter_map(|(u, d)| Some((l.word(u, l.text(d))?, d.clone()))).collect();
        l
    }

    fn file_at(&self, s: &Span) -> usize {
        self.files.partition_point(|f| f.0 <= s.start).saturating_sub(1)
    }

    fn text(&self, s: &Span) -> &str {
        let f = &self.project.files[self.file_at(s)];
        f.src.get(s.start - f.base..s.end - f.base).unwrap_or_default()
    }

    fn key(&self, s: &Span) -> Option<Key> {
        let (base, file) = self.files[self.file_at(s)];
        Some((file?, s.start - base))
    }

    fn has(&self, file: u32) -> bool {
        self.files.iter().any(|f| f.1 == Some(file))
    }

    /// The word of `physics::Body`, `T::Item`, `List<Body>` that names the declaration
    /// `want`: the one written like it, otherwise (a name given by `as`) the last of the path.
    fn word(&self, at: &Span, want: &str) -> Option<Span> {
        let words = &self.words[self.file_at(at)];
        let first = words.partition_point(|w| w.1.start < at.start);
        let mut path: Vec<&Span> = Vec::new();
        let mut after = false;
        for (name, s) in words[first..].iter().take_while(|w| w.1.end <= at.end) {
            if !path.is_empty() && *name != after {
                break;
            }
            if *name {
                path.push(s);
            }
            after = !*name;
        }
        path.iter().rev().find(|s| self.text(s) == want).or(path.last()).map(|s| (*s).clone())
    }

    /// Whether a name the compiler did not follow may be one that is declared: in a `quote`,
    /// in code left out by `#[cfg(...)]` that no program has (`seen`: the parts that one has), or
    /// anywhere when the checker stopped at a mistake. Otherwise it is something built in
    /// (`a.len` of an array).
    fn open(&self, s: &Span, seen: &HashSet<(Key, Key)>) -> bool {
        let broken = || self.errors.iter().any(|d| self.file_at(&self.project.resolve(d).span) == self.file_at(s));
        let inside = |q: &Span| q.start <= s.start && s.end <= q.end;
        self.quotes.iter().any(inside) || self.project.regions.iter().any(|r| !r.active && inside(&r.span) && !self.part(&r.span).is_some_and(|p| seen.contains(&p))) || broken()
    }

    /// A part of a file with `#[cfg(...)]`.
    fn part(&self, s: &Span) -> Option<(Key, Key)> {
        Some((self.key(s)?, self.key(&(s.end - 1..s.end))?))
    }

    /// Whether the word `name` stands in the span.
    fn has_word(&self, s: &Span, name: &str) -> bool {
        self.words[self.file_at(s)].iter().any(|w| w.0 && s.start <= w.1.start && w.1.end <= s.end && self.text(&w.1) == name)
    }

    /// `file:line` of a span.
    fn place(&self, s: &Span) -> String {
        let p = self.project.place(s.start);
        p.rsplit_once(':').map_or(p.clone(), |x| x.0.to_string()).replace('\\', "/")
    }

    fn error(&self, d: &Diag) -> String {
        let d = self.project.resolve(d);
        format!("{} ({})", crate::same_names::plain(&d.msg).replace(crate::types::TRAIT_MARK, ""), self.place(&d.span))
    }

    /// The declarations of `family` that are in this program.
    fn declared(&self, family: &HashSet<Key>) -> HashSet<usize> {
        let mine = |d: &Span| self.key(d).is_some_and(|k| family.contains(&k));
        self.links.iter().map(|l| &l.1).chain(self.refs.same.iter().flat_map(|(a, b)| [a, b])).filter(|d| mine(d)).map(|d| d.start).collect()
    }

    /// Adds the declarations that share their name with one of `family`.
    fn grow(&self, family: &mut HashSet<Key>) -> bool {
        let before = family.len();
        let same: Vec<(Key, Key)> = self.refs.same.iter().filter_map(|(a, b)| Some((self.key(a)?, self.key(b)?))).collect();
        loop {
            let n = family.len();
            for (a, b) in &same {
                if family.contains(a) != family.contains(b) {
                    family.insert(*a);
                    family.insert(*b);
                }
            }
            if family.len() == n {
                return n > before;
            }
        }
    }
}

impl World {
    fn number(&self, p: &Path) -> u32 {
        let p = plain(p);
        let mut known = self.known.borrow_mut();
        let i = known.iter().position(|k| *k == p).unwrap_or_else(|| {
            known.push(p);
            known.len() - 1
        });
        i as u32
    }

    fn path(&self, file: u32) -> PathBuf {
        self.known.borrow()[file as usize].clone()
    }

    fn loaded(&self, entry: &Path, setting: &Setting, project: Project, program: Program) -> Loaded {
        let own_std = self.in_std(&self.file);
        Loaded::new(entry.to_path_buf(), setting.clone(), project, program, &|p| self.number(p), &|m| m.starts_with("std::") && !own_std)
    }

    /// Loads the program that starts with `entry`, with `changed` in the place of the files.
    fn load(&self, entry: &Path, setting: &Setting, changed: &HashMap<PathBuf, String>) -> Result<(Project, Program), (Project, Vec<Diag>)> {
        crate::cfg_query::assume(setting);
        let read = |p: &Path| -> std::io::Result<String> {
            let p = plain(p);
            match changed.get(&p).or_else(|| self.texts.iter().find(|t| t.0 == p).map(|t| &t.1)) {
                Some(t) => Ok(t.clone()),
                None => std::fs::read_to_string(&p),
            }
        };
        let own = entry.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut roots = if self.main.as_deref() == Some(entry) { vec![self.root.clone()] } else { vec![own, modules::project_root(entry)] };
        if self.main.is_some() && !roots.contains(&self.root) {
            // (a test, or a module that the main file does not use yet)
            roots.insert(0, self.root.clone());
        }
        roots.dedup();
        let mut failed = None;
        for root in roots {
            let src = read(entry).unwrap_or_default();
            let (project, result) = modules::load(entry, &entry.display().to_string(), src, &root, self.std_dir.clone(), &read, true);
            match result {
                Ok(p) => return Ok((project, p)),
                Err(d) => failed = failed.or(Some((project, d))),
            }
        }
        Err(failed.unwrap())
    }

    fn program(&self, entry: &Path, setting: &Setting) -> Result<Loaded, String> {
        match self.load(entry, setting, &HashMap::default()) {
            Ok((project, p)) => Ok(self.loaded(entry, setting, project, p)),
            Err((project, errors)) => {
                let d = project.resolve(&errors[0]);
                let at = project.place(d.span.start);
                Err(format!("the program has a mistake that must be fixed first: {} ({})", d.msg, at.rsplit_once(':').map_or(at.as_str(), |x| x.0).replace('\\', "/")))
            }
        }
    }

    fn in_std(&self, p: &Path) -> bool {
        self.std_dir.as_ref().is_some_and(|s| p.starts_with(plain(s)))
    }

    /// The program with the file: the project, or the file on its own.
    fn first(&self) -> Result<Loaded, String> {
        let now = Setting::current(true);
        if let Some(m) = self.main.as_ref().filter(|m| **m != self.file) {
            let l = self.program(m, &now);
            match l {
                Ok(l) if l.has(self.number(&self.file)) => return Ok(l),
                // (the mistake may have kept the file from being found)
                Err(e) if self.program(&self.file, &now).is_err() => return Err(e),
                _ => {}
            }
        }
        self.program(&self.file, &now)
    }

    /// The names a file has in `use`: its own, and those in `[modules]` of flint.toml.
    fn module_names(&self, file: &Path) -> Vec<String> {
        let mut out: Vec<String> = file.file_stem().map(|s| s.to_string_lossy().to_string()).into_iter().collect();
        if let Ok(m) = modules::MODULE_MAP.lock() {
            out.extend(m.iter().filter(|(_, p)| plain(p) == file).map(|(n, _)| n.clone()));
        }
        out
    }

    /// The programs of the project that `known` does not have, that have the word `old` and
    /// that may use one of the files `declared`.
    fn others(&self, known: Loaded, old: &str, declared: &[PathBuf]) -> Vec<Loaded> {
        let mut files = Vec::new();
        let dir = match &self.std_dir {
            Some(s) if self.in_std(&self.file) => plain(s).parent().map(Path::to_path_buf).unwrap_or_default(),
            _ => self.root.clone(),
        };
        let _ = crate::fmt_files::walk(&dir, &mut files);
        files.sort();
        // (the main file first: it brings its modules)
        let mut texts: Vec<(PathBuf, Vec<Token>)> = Vec::new();
        for f in self.main.iter().cloned().chain(files) {
            let f = plain(&f);
            let open = self.texts.iter().find(|t| t.0 == f).map(|t| t.1.clone());
            let Some(src) = open.or_else(|| std::fs::read_to_string(&f).ok()) else { continue };
            if !texts.iter().any(|t| t.0 == f) {
                texts.push((f, lexer::lex_loose(&src).into_iter().map(|t| t.0).collect()));
            }
        }
        // What names the files in a `use`, also through other files. (The names of the
        // standard library are known without a `use`.)
        let mut names: HashSet<String> = declared.iter().flat_map(|f| self.module_names(f)).collect();
        let mut near = vec![self.in_std(&self.file); texts.len()];
        loop {
            let before = names.len();
            for (i, (f, tokens)) in texts.iter().enumerate() {
                let uses = || tokens.split(|t| *t == Token::Use).skip(1).flat_map(|u| u.iter().take_while(|t| **t != Token::Semi));
                if !near[i] && uses().any(|t| matches!(t, Token::Ident(n) if names.contains(n))) {
                    near[i] = true;
                    names.extend(self.module_names(f));
                }
            }
            if names.len() == before {
                break;
            }
        }
        let setting = known.setting.clone();
        let mut out = vec![known];
        for ((f, tokens), near) in texts.into_iter().zip(near) {
            let has = tokens.iter().any(|t| matches!(t, Token::Ident(n) if n == old));
            if !near || !has || out.iter().any(|l| l.has(self.number(&f))) {
                continue;
            }
            if let Ok(l) = self.program(&f, &setting) {
                out.push(l);
            }
        }
        out
    }

    /// Adds the programs again as they are under other settings, so that every part with
    /// `#[cfg(...)]` that has the word `name` is in one of them. A part that cannot be
    /// compiled here (it needs a C header of another system) stays out.
    fn under_settings(&self, mut programs: Vec<Loaded>, name: &str) -> Vec<Loaded> {
        let entries: Vec<PathBuf> = programs.iter().map(|l| l.entry.clone()).collect();
        for entry in entries {
            let mut tried: Vec<Setting> = programs.iter().filter(|l| l.entry == entry).map(|l| l.setting.clone()).collect();
            while tried.len() < crate::cfg_query::MOST_SETTINGS {
                let seen = seen(&programs);
                let next = programs.iter().filter(|l| l.entry == entry).find_map(|l| {
                    let parts = l.project.regions.iter().filter(|r| !r.active && l.part(&r.span).is_some_and(|p| !seen.contains(&p)) && l.has_word(&r.span, name));
                    parts.filter_map(|r| l.setting.with(&r.conditions)).find(|s| !tried.contains(s))
                });
                let Some(next) = next else { break };
                programs.extend(self.program(&entry, &next));
                tried.push(next);
            }
        }
        programs
    }

    /// Why the declarations of `family` must keep their name.
    fn fixed(&self, l: &Loaded, family: &HashSet<Key>, old: &str) -> Option<String> {
        for d in &l.declared(family) {
            let at = *d..*d + old.len();
            let i = l.file_at(&at);
            let f = &l.project.files[i];
            if f.module.starts_with("c::") {
                return Some(format!("`{old}` comes from a C header (`{}`)", f.module.trim_start_matches("c::")));
            }
            if f.module.starts_with("std::") && !self.in_std(&self.file) {
                return Some(format!("`{old}` belongs to the standard library ({})", l.place(&at)));
            }
            if let Some(f) = l.program.funcs.iter().find(|f| f.name.1.start == *d) {
                if f.name.0 == "main" {
                    return Some("the program starts with the function `main`".to_string());
                }
                if f.c_abi && !f.c_export {
                    return Some(format!("`{old}` is the name of a function of a C library ({})", l.place(&at)));
                }
                if f.export {
                    return Some(format!("C code finds the function under the name `{old}` ({})", l.place(&at)));
                }
            }
            if l.program.globals.iter().any(|g| g.name.1.start == *d && g.export) {
                return Some(format!("C code finds the variable under the name `{old}` ({})", l.place(&at)));
            }
        }
        None
    }

    /// Loads the changed programs again: every name must refer to what it did before.
    fn verify(&self, programs: &[&Loaded], edits: &[&Edit], what: &str) -> Result<(), String> {
        let mut by_file: BTreeMap<u32, Vec<&Edit>> = BTreeMap::new();
        for e in edits {
            by_file.entry(e.file).or_default().push(e);
        }
        by_file.values_mut().for_each(|v| v.sort_by_key(|e| e.span.start));
        let mut changed: HashMap<PathBuf, String> = HashMap::default();
        for l in programs {
            for (f, (_, n)) in l.project.files.iter().zip(&l.files) {
                let Some((n, list)) = n.and_then(|n| Some((n, by_file.get(&n)?))) else { continue };
                changed.entry(self.path(n)).or_insert_with(|| apply(&f.src, list));
            }
        }
        // How far the text behind each change moves.
        let shifts: BTreeMap<u32, Vec<(usize, isize)>> = by_file
            .iter()
            .map(|(n, list)| {
                let mut by = 0;
                let one = |e: &&Edit| {
                    by += e.text.len() as isize - e.span.len() as isize;
                    (e.span.start, by)
                };
                (*n, list.iter().map(one).collect())
            })
            .collect();
        let moved = |(n, at): Key| -> Key {
            let list = shifts.get(&n).map(Vec::as_slice).unwrap_or_default();
            let i = list.partition_point(|s| s.0 < at);
            (n, if i == 0 { at } else { (at as isize + list[i - 1].1) as usize })
        };
        for l in programs {
            let new = match self.load(&l.entry, &l.setting, &changed) {
                Ok((project, p)) => self.loaded(&l.entry, &l.setting, project, p),
                Err((project, errors)) => {
                    let d = project.resolve(&errors[0]);
                    let at = project.place(d.span.start);
                    return Err(format!("{what}: {} ({})", d.msg, at.rsplit_once(':').map_or(at.as_str(), |x| x.0).replace('\\', "/")));
                }
            };
            let place = |l: &Loaded, d: &Diag| l.key(&l.project.resolve(d).span);
            let known: HashSet<Key> = l.errors.iter().filter_map(|d| place(l, d)).map(&moved).collect();
            if let Some(d) = new.errors.iter().find(|d| place(&new, d).is_none_or(|k| !known.contains(&k))) {
                return Err(format!("{what}: {}", new.error(d)));
            }
            let link = |l: &Loaded, (u, d): &(Span, Span)| Some((l.key(u)?, l.key(d)?));
            let old: HashSet<(Key, Key)> = l.links.iter().filter_map(|x| link(l, x)).map(|(u, d)| (moved(u), moved(d))).collect();
            let now: HashSet<(Key, Key)> = new.links.iter().filter_map(|x| link(&new, x)).collect();
            let differs = new.links.iter().find(|x| link(&new, x).is_some_and(|k| !old.contains(&k)));
            if let Some((u, d)) = differs {
                return Err(format!("{what}: `{}` ({}) would then be the one declared at {}", new.text(u), new.place(u), new.place(d)));
            }
            let lost = l.links.iter().find(|x| link(l, x).is_some_and(|(u, d)| !now.contains(&(moved(u), moved(d)))));
            if let Some((u, _)) = lost {
                return Err(format!("{what}: `{}` ({}) would then mean something else", l.text(u), l.place(u)));
            }
        }
        Ok(())
    }

    /// The name at the cursor (`line` and `col` as editors count them) and, with a new name,
    /// the changes that give it to it.
    pub fn answer(&self, line: usize, col: usize, to: Option<&str>) -> String {
        match self.rename(line, col, to) {
            Ok(json) => json,
            Err(e) => format!("{{\"error\":{}}}", json_str(&e)),
        }
    }

    fn rename(&self, line: usize, col: usize, to: Option<&str>) -> Result<String, String> {
        let first = self.first()?;
        let i = first.files.iter().position(|f| f.1 == Some(self.number(&self.file))).ok_or("the file is not a part of the program")?;
        let base = first.project.files[i].base;
        let at = base + crate::complete::offset(&first.project.files[i].src, line, col);
        // (between two names the one that starts here)
        let here = first.words[i].iter().rev().find(|w| w.0 && w.1.start <= at && at <= w.1.end).map(|w| w.1.clone());
        let here = here.ok_or("there is no name here that can be renamed")?;
        let name = first.text(&here).to_string();
        let defs: Vec<Span> = first.links.iter().filter(|l| l.0 == here).map(|l| l.1.clone()).collect();
        let mut family: HashSet<Key> = defs.iter().filter(|d| first.text(d) == name).filter_map(|d| first.key(d)).collect();
        // `Body as B`: only this file calls it `B`.
        let alias = if family.is_empty() { defs.iter().find(|d| first.project.names.iter().any(|(s, _)| first.text(s) == name && first.links.iter().any(|l| l.0 == *s && l.1 == **d))).cloned() } else { None };
        if family.is_empty() && alias.is_none() {
            if first.refs.pairs.iter().any(|(u, d)| first.word(u, &name).as_ref() == Some(&here) && first.key(d).is_none()) {
                return Err(format!("`{name}` is made by a `#[derive(...)]`"));
            }
            let module = |f: &modules::SourceFile| f.module.rsplit("::").next() == Some(name.as_str());
            if first.project.files.iter().any(module) {
                return Err(format!("`{name}` is a module: it is called like its file"));
            }
            return Err(format!("`{name}` is not declared in this program, so it cannot be renamed"));
        }
        first.grow(&mut family);
        let cannot = |why: String| format!("`{name}` cannot be renamed: {why}");
        if let Some(why) = self.fixed(&first, &family, &name) {
            return Err(cannot(why));
        }
        let local = here.start - base..here.end - base;
        let Some(to) = to else {
            return Ok(format!("{{\"range\":{},\"name\":{}}}", json_range(&first.project.files[i].src, &local), json_str(&name)));
        };
        if !matches!(lexer::lex(to).as_deref(), Ok([(Token::Ident(n), _)]) if n == to) || to == "_" {
            return Err(format!("`{to}` cannot be a name: use letters, digits and `_` (not a digit first), and no word of the language"));
        }
        if to == name {
            return Ok("{\"edits\":[]}".to_string());
        }
        let what = format!("`{name}` cannot be renamed to `{to}`");

        if let Some(d) = alias {
            let (decl, file) = (first.key(&d), first.files[i].1);
            let programs = self.under_settings(vec![first], &name);
            let mut edits: BTreeMap<Key, Edit> = BTreeMap::new();
            for l in &programs {
                let mine = |x: &&(Span, Span)| l.key(&x.1) == decl && l.files[l.file_at(&x.0)].1 == file && l.text(&x.0) == name;
                edits.extend(edits_at(l, l.links.iter().filter(mine).map(|x| x.0.clone()), to, true).into_iter().map(|e| ((e.file, e.span.start), e)));
            }
            let edits: Vec<Edit> = edits.into_values().collect();
            self.verify(&programs.iter().collect::<Vec<_>>(), &edits.iter().collect::<Vec<_>>(), &what)?;
            return Ok(self.json(&programs, &edits));
        }

        let shared = first.declared(&family).iter().any(|d| first.refs.shared.contains(d));
        let declared: Vec<PathBuf> = family.iter().map(|k| self.path(k.0)).collect();
        let programs = if shared { self.others(first, &name, &declared) } else { vec![first] };
        let mut programs = self.under_settings(programs, &name);
        while programs.iter().any(|l| l.grow(&mut family)) || counterparts(&programs, &mut family, &name) {}
        let seen = seen(&programs);
        programs.retain(|l| !l.declared(&family).is_empty());
        if let Some(why) = programs.iter().find_map(|l| self.fixed(l, &family, &name)) {
            return Err(cannot(why));
        }
        let mut edits: BTreeMap<Key, Edit> = BTreeMap::new();
        let mut unknown: BTreeMap<Key, Edit> = BTreeMap::new();
        for l in &programs {
            let defs = l.declared(&family);
            let uses = l.links.iter().filter(|x| defs.contains(&x.1.start) && l.text(&x.0) == name).map(|x| x.0.clone());
            edits.extend(edits_at(l, uses, to, true).into_iter().map(|e| ((e.file, e.span.start), e)));
        }
        if shared {
            let known: HashSet<Key> = programs.iter().flat_map(|l| l.links.iter().filter_map(|x| l.key(&x.0))).collect();
            for l in &programs {
                let mine = |s: &Span| {
                    !l.project.files[l.file_at(s)].module.starts_with("c::") && l.text(s) == name && l.open(s, &seen) && !l.project.links.iter().any(|(_, u, _)| u.start <= s.start && s.end <= u.end)
                };
                // (`ptr` of `ptr::read` is a module)
                let module = |at: usize, words: &[(bool, Span)]| words.get(at + 1).is_some_and(|w| !w.0) && words.get(at + 2).and_then(|w| l.key(&w.1)).is_some_and(|k| known.contains(&k));
                let words = l.words.iter().flat_map(|f| f.iter().enumerate().filter(|(n, w)| w.0 && mine(&w.1) && !module(*n, f))).map(|(_, w)| w.1.clone());
                let all = edits_at(l, words, to, false).into_iter().map(|e| ((e.file, e.span.start), e));
                unknown.extend(all.filter(|(k, _)| !known.contains(k)));
            }
        }
        let refs: Vec<&Loaded> = programs.iter().collect();
        let sure: Vec<&Edit> = edits.values().collect();
        let unsure: Vec<&Edit> = unknown.values().collect();
        if let Err(e) = self.verify(&refs, &sure, &what) {
            // The names the compiler could not follow may be what is missing.
            let all: Vec<&Edit> = sure.iter().chain(&unsure).copied().collect();
            if unsure.is_empty() || self.verify(&refs, &all, &what).is_err() {
                return Err(e);
            }
            unknown.values_mut().for_each(|e| e.sure = true);
        }
        edits.extend(unknown);
        let edits: Vec<Edit> = edits.into_values().collect();
        Ok(self.json(&programs, &edits))
    }

    fn json(&self, programs: &[Loaded], edits: &[Edit]) -> String {
        let src = |n: u32| programs.iter().find_map(|l| l.files.iter().position(|x| x.1 == Some(n)).map(|i| l.project.files[i].src.as_str())).unwrap_or_default();
        let items: Vec<String> = edits
            .iter()
            .map(|e| format!("{{\"file\":{},\"range\":{},\"text\":{},\"sure\":{}}}", json_str(&self.path(e.file).display().to_string()), json_range(src(e.file), &e.span), json_str(&e.text), e.sure))
            .collect();
        format!("{{\"edits\":[{}]}}", items.join(","))
    }
}

/// The parts with `#[cfg(...)]` that one of the programs has.
fn seen(programs: &[Loaded]) -> HashSet<(Key, Key)> {
    programs.iter().flat_map(|l| l.project.regions.iter().filter(|r| r.active).filter_map(|r| l.part(&r.span))).collect()
}

/// Two functions `open`, one for Windows and one for the rest, are one name: a call that
/// means the first in one program means the second in another. Adds the second to `family`.
fn counterparts(programs: &[Loaded], family: &mut HashSet<Key>, name: &str) -> bool {
    if programs.iter().all(|l| l.setting == programs[0].setting) {
        return false;
    }
    let mut decls: Vec<HashSet<Key>> = Vec::new();
    let mut targets: Vec<HashMap<Key, Vec<Key>>> = Vec::new();
    for l in programs {
        let mut t: HashMap<Key, Vec<Key>> = HashMap::default();
        for (u, d) in &l.links {
            if let (Some(u), Some(k)) = (l.key(u), l.key(d).filter(|_| l.text(d) == name)) {
                t.entry(u).or_default().push(k);
            }
        }
        decls.push(t.values().flatten().copied().collect());
        targets.push(t);
    }
    let mut more: Vec<Key> = Vec::new();
    for (p, t) in targets.iter().enumerate() {
        for (u, ds) in t {
            for d in ds.iter().filter(|d| family.contains(*d)) {
                let others = (0..programs.len()).filter(|&q| q != p && !decls[q].contains(d));
                more.extend(others.filter_map(|q| targets[q].get(u)).flatten().filter(|x| !ds.contains(x)));
            }
        }
    }
    let before = family.len();
    family.extend(more);
    family.len() > before
}

/// The places of `quote { ... }`.
fn quoted(tokens: &[(Token, Span)]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < tokens.len() {
        if !matches!((&tokens[i].0, &tokens[i + 1].0), (Token::Ident(n), Token::LBrace) if n == "quote") {
            i += 1;
            continue;
        }
        let mut depth = 0;
        let mut k = i + 1;
        while k < tokens.len() {
            match tokens[k].0 {
                Token::LBrace => depth += 1,
                Token::RBrace => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            k += 1;
        }
        out.push(tokens[i].1.start..tokens[k.min(tokens.len() - 1)].1.end);
        i = k;
    }
    out
}

fn edits_at(l: &Loaded, spans: impl Iterator<Item = Span>, to: &str, sure: bool) -> Vec<Edit> {
    spans.filter_map(|s| l.key(&s).map(|(file, at)| Edit { file, span: at..at + s.len(), text: to.to_string(), sure })).collect()
}

/// `src` with the changes (in the order of their places).
fn apply(src: &str, edits: &[&Edit]) -> String {
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for e in edits.iter().filter(|e| e.span.end <= src.len()) {
        if e.span.start < at {
            continue; // (the same place twice)
        }
        out.push_str(&src[at..e.span.start]);
        out.push_str(&e.text);
        at = e.span.end;
    }
    out.push_str(&src[at..]);
    out
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;
