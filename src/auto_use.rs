//! For `flint complete`: the `pub` names of the standard library and of the project that
//! a file does not have yet, and the `use` that brings one of them.
//!
//! The files are only lexed here. Which names are public is seen from the tokens; what
//! they are is checked as always, once the `use` is written.

use super::{parse_use, same_file, Kind, Loader, SourceFile, UseDecl, MODULE_MAP, NO_HEAP, NO_STD};
use crate::complete::{self, Context};
use crate::lexer::{self, Token};
use crate::tables::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

type Span = std::ops::Range<usize>;

/// A change of the text of the file: what comes in the place of `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub at: Span,
    pub text: String,
}

/// A name that needs a `use`.
#[derive(Clone)]
pub struct Unused {
    pub name: String,
    pub kind: &'static str,
    /// `std::heap::List`, `std::math`
    pub path: String,
    /// Its declaration in `Found::files`; `None`: a module.
    pub decl: Option<Span>,
    /// A function without parameters.
    pub no_params: bool,
    pub edit: Edit,
}

#[derive(Default)]
pub struct Found {
    pub files: Vec<SourceFile>,
    pub names: Vec<Unused>,
}

struct Decl {
    name: String,
    kind: &'static str,
    at: Span,
    no_params: bool,
}

/// The `pub` names of one file.
#[derive(Default)]
struct Names {
    decls: Vec<Decl>,
    /// `pub use std::heap::String;`: the name here and what it stands for.
    passed_on: Vec<(String, String)>,
    /// `pub use std::core::*;`
    globs: Vec<String>,
    no_std: bool,
    /// It has a `main`, so it is a program and not a module.
    is_program: bool,
}

/// The tokens of another file, without what `#[cfg(...)]` leaves out.
fn visible(src: &str, module: &str) -> Vec<(Token, Span)> {
    let setting = crate::cfg::Setting::current(!module.starts_with("std::"));
    crate::cfg_attr::leave_out(lexer::lex_loose(src), &setting, &mut Vec::new(), &mut Vec::new()).tokens
}

fn names_of(tokens: &[(Token, Span)]) -> Names {
    let mut out = Names::default();
    let word = |i: usize| if let Some((Token::Ident(n), _)) = tokens.get(i) { Some(n.as_str()) } else { None };
    let mut depth = 0i32;
    let mut i = 0;
    while let Some((t, _)) = tokens.get(i) {
        match t {
            Token::LBrace | Token::LParen | Token::LBracket => depth += 1,
            Token::RBrace | Token::RParen | Token::RBracket => depth -= 1,
            Token::Hash if tokens.get(i + 1).is_some_and(|x| x.0 == Token::Bang) => out.no_std |= word(i + 3) == Some("noStd"),
            Token::Fn if depth == 0 && word(i + 1) == Some("main") => out.is_program = true,
            Token::Pub if depth == 0 => {
                let end = (i..tokens.len()).find(|&k| tokens[k].0 == Token::Semi).unwrap_or(tokens.len());
                if tokens.get(i + 1).is_some_and(|x| x.0 == Token::Use) {
                    if let Ok(u) = parse_use(&tokens[i + 1..end], tokens.get(end)) {
                        out.pass_on(&u);
                    }
                    i = end;
                    continue;
                }
                if !is_generator(&tokens[..i]) {
                    out.decls.extend(decl_at(tokens, i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Whether the attributes at the end of `t` say that a generator follows (`#[deriveMacro(Hash)]`):
/// it is no function for programs.
fn is_generator(t: &[(Token, Span)]) -> bool {
    let from = t.iter().rposition(|x| matches!(x.0, Token::Semi | Token::RBrace)).map_or(0, |i| i + 1);
    t[from..].windows(2).any(|w| w[0].0 == Token::LBracket && matches!(&w[1].0, Token::Ident(n) if n == "deriveMacro"))
}

/// What the declaration at `i` (after `pub`) declares.
fn decl_at(tokens: &[(Token, Span)], i: usize) -> Option<Decl> {
    let mut depth = 0i32;
    let mut constant = false;
    for k in i..tokens.len() {
        let named = |at: usize, kind: Kind| match tokens.get(at) {
            Some((Token::Ident(n), s)) => {
                let kind = if kind == Kind::Global { "constant" } else { kind.word() };
                let no_params = tokens.get(at + 2).is_some_and(|x| x.0 == Token::RParen);
                Some(Decl { name: n.clone(), kind, at: s.clone(), no_params })
            }
            _ => None,
        };
        match &tokens[k].0 {
            Token::LParen | Token::LBracket => depth += 1,
            Token::RParen | Token::RBracket => depth -= 1,
            _ if depth > 0 => {}
            // (`union` is a word only here)
            Token::Struct => return named(k + 1, Kind::Struct),
            Token::Ident(n) if n == "union" && matches!(tokens.get(k + 1), Some((Token::Ident(_), _))) => return named(k + 1, Kind::Struct),
            Token::Enum => return named(k + 1, Kind::Enum),
            Token::Trait => return named(k + 1, Kind::Trait),
            Token::Type => return named(k + 1, Kind::Alias),
            // (a constant may hold a function: `const i32 fn(i32) F = ..`)
            Token::Fn if matches!(tokens.get(k + 1), Some((Token::Ident(_), _))) => return named(k + 1, Kind::Func),
            Token::Const | Token::Static => constant = true,
            Token::Eq if constant => return named(k - 1, Kind::Global),
            Token::Eq | Token::Semi | Token::LBrace | Token::RBrace => return None,
            _ => {}
        }
    }
    None
}

fn joined(path: &[crate::ast::Spanned<String>]) -> String {
    path.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join("::")
}

impl Names {
    fn pass_on(&mut self, u: &UseDecl) {
        let path = joined(&u.path);
        match &u.items {
            _ if u.glob => self.globs.push(path),
            Some(items) => self.passed_on.extend(items.iter().map(|(n, a)| (a.as_ref().unwrap_or(n).0.clone(), format!("{path}::{}", n.0)))),
            None => self.passed_on.extend(u.alias.as_ref().or(u.path.last()).map(|n| (n.0.clone(), path))),
        }
    }
}

/// The `.fl` files under `dir` with the names of their modules. The search is short: a
/// single file may lie in a folder with anything else.
fn module_files(dir: &Path, prefix: &str, skip: &dyn Fn(&Path) -> bool) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), prefix.to_string(), 0)];
    let mut left = 4000;
    while let Some((dir, prefix, depth)) = todo.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            left -= 1;
            if left == 0 {
                return out;
            }
            let path = e.path();
            let Some(name) = path.file_stem().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            let is_name = !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            let Ok(kind) = e.file_type() else { continue };
            if !is_name || skip(&path) {
                continue;
            }
            if kind.is_dir() {
                if depth < 6 && path.extension().is_none() && name != "build" && name != "target" && !path.join(crate::project::FILE).is_file() {
                    todo.push((path, format!("{prefix}{name}::"), depth + 1));
                }
            } else if path.extension().is_some_and(|x| x == "fl") {
                out.push((format!("{prefix}{name}"), path));
            }
        }
    }
    out
}

impl Loader<'_> {
    /// Finds the names that file `i`, the one with the cursor, does not have.
    pub(super) fn find_unused(&mut self, i: usize) {
        let first = match complete::with(|s| s.context.clone()).flatten() {
            Some(Context::Path { segs, root: false }) => Some(segs[0].clone()),
            Some(Context::Name | Context::Fields { .. } | Context::Arm) => None,
            _ => return,
        };
        // `List::`: only when the file itself says nothing about `List`.
        if first.as_ref().is_some_and(|n| self.has_name(i, n)) {
            return;
        }
        let Some(mut found) = self.names_elsewhere(i) else { return };
        match first {
            None => {
                complete::with(|s| s.unused = Some(found));
            }
            Some(n) => {
                found.names.retain(|u| u.name == n && !matches!(u.kind, "function" | "constant"));
                let Some(u) = found.names.into_iter().min_by_key(|u| (!self.by_module.contains_key(u.path.rsplit_once("::").map_or("", |p| p.0)), u.path.matches("::").count(), u.path.clone())) else { return };
                // As if the `use` were there already.
                let path = u.path.split("::").map(|s| (s.to_string(), 0..0)).collect();
                self.resolve_use(i, &UseDecl { path, items: None, alias: None, span: 0..0, c_header: None, is_pub: false, glob: false });
                complete::with(|s| s.needs_use = Some((u.path, u.edit)));
            }
        }
    }

    /// Whether file `i` declares `name`, has it from a `use` or from the prelude.
    fn has_name(&self, i: usize, name: &str) -> bool {
        let m = &self.mods[i];
        if matches!(name, "Self" | "Option") || crate::types::Type::from_name(name).is_some() || m.aliases.contains_key(name) || m.imports.contains_key(name) {
            return true;
        }
        let declares = |t: &Token| matches!(t, Token::Struct | Token::Enum | Token::Trait | Token::Type) || matches!(t, Token::Ident(n) if n == "union");
        if m.tokens.windows(2).any(|w| declares(&w[0].0) && matches!(&w[1].0, Token::Ident(n) if n == name)) {
            return true;
        }
        self.prelude_names(i).contains(name)
    }

    fn prelude_names(&self, i: usize) -> HashSet<String> {
        let mut out = HashSet::default();
        let Some(std) = &self.std_dir else { return out };
        let mut todo = vec![self.prelude_of(i).to_string()];
        let mut seen = HashSet::default();
        while let Some(m) = todo.pop() {
            if !seen.insert(m.clone()) {
                continue;
            }
            let Ok(src) = (self.read)(&std.join(m.replace("::", "/")).with_extension("fl")) else { continue };
            let names = names_of(&visible(&src, "std::"));
            out.extend(names.decls.into_iter().map(|d| d.name));
            out.extend(names.passed_on.into_iter().map(|p| p.0));
            todo.extend(names.globs.iter().filter_map(|g| g.strip_prefix("std::")).map(str::to_string));
        }
        out
    }

    fn names_elsewhere(&mut self, i: usize) -> Option<Found> {
        let here = self.files[self.mods[i].file].path.clone();
        let std = self.std_dir.clone();
        let mut list: Vec<(String, PathBuf)> = Vec::new();
        if let Some(std) = &std {
            list.extend(module_files(std, "std::", &|_| false));
        }
        let main = self.files[0].path.clone();
        list.extend(module_files(&self.root, "", &|p| std.as_ref().is_some_and(|s| same_file(p, s))));
        list.extend(MODULE_MAP.lock().map(|m| m.iter().map(|(n, p)| (n.clone(), p.clone())).collect::<Vec<_>>()).unwrap_or_default());
        let no_heap = NO_HEAP.load(Ordering::Relaxed);
        let no_std = NO_STD.load(Ordering::Relaxed) || self.mods[i].no_std;
        list.retain(|(_, p)| ![&here, &main].into_iter().any(|f| f.file_name() == p.file_name() && same_file(f, p)));

        let mut found = Found::default();
        let mut modules: HashMap<String, (usize, Names)> = HashMap::default();
        let mut base = 0;
        list.sort();
        for (module, path) in list {
            let Ok(src) = (self.read)(&path) else { continue };
            // (most files of a folder that is no project have nothing to offer)
            if !src.contains("pub ") {
                continue;
            }
            let names = names_of(&visible(&src, &module));
            if names.is_program || names.decls.is_empty() && names.passed_on.is_empty() {
                continue;
            }
            let end = base + src.len() + 1;
            modules.insert(module.clone(), (found.files.len(), names));
            found.files.push(SourceFile { name: String::new(), path, module, src, base, origin: None });
            base = end;
        }
        let usable = |m: &str, n: &Names| {
            let std_part = m.strip_prefix("std::").map(|r| r.split("::").next().unwrap_or(r));
            !(no_heap && matches!(std_part, Some("heap" | "alloc"))) && (!no_std || n.no_std)
        };

        // Every item by where it is declared, with the best path to it: the shortest one.
        let mut best: HashMap<String, (usize, bool, String)> = HashMap::default();
        for f in &found.files {
            let (_, names) = &modules[&f.module];
            if !usable(&f.module, names) {
                continue;
            }
            let own = names.decls.iter().map(|d| (d.name.clone(), format!("{}::{}", f.module, d.name), false));
            let others = names.passed_on.iter().map(|(n, full)| (n.clone(), full.clone(), true));
            for (name, full, passed_on) in own.chain(others) {
                let Some(full) = declared_at(&modules, full) else { continue };
                let path = format!("{}::{name}", f.module);
                let new = (path.matches("::").count(), passed_on, path);
                match best.get(&full) {
                    Some(old) if *old <= new => {}
                    _ => drop(best.insert(full, new)),
                }
            }
        }
        let place = UsePlace::new(self, i)?;
        for (full, (_, _, path)) in best {
            let (module, name) = full.rsplit_once("::")?;
            let (file, names) = &modules[module];
            let d = names.decls.iter().find(|d| d.name == name)?;
            let base = found.files[*file].base;
            let shown = path.rsplit_once("::")?.1.to_string();
            let edit = place.edit(&path, true);
            found.names.push(Unused { name: shown, kind: d.kind, decl: Some(d.at.start + base..d.at.end + base), no_params: d.no_params, edit, path });
        }
        for f in &found.files {
            if usable(&f.module, &modules[&f.module].1) {
                let name = f.module.rsplit("::").next().unwrap_or_default().to_string();
                found.names.push(Unused { name, kind: "module", path: f.module.clone(), decl: None, no_params: false, edit: place.edit(&f.module, false) });
            }
        }
        Some(found)
    }
}

/// The full name of the declaration that `full` stands for, through `pub use`.
fn declared_at(modules: &HashMap<String, (usize, Names)>, mut full: String) -> Option<String> {
    for _ in 0..32 {
        let (m, n) = full.rsplit_once("::")?;
        let names = &modules.get(m)?.1;
        if names.decls.iter().any(|d| d.name == n) {
            return Some(full);
        }
        full = names.passed_on.iter().find(|p| p.0 == n)?.1.clone();
    }
    None
}

/// The `use` declarations of the file and where a new one belongs.
struct UsePlace {
    /// `use std::heap::{List, String};`: the module, and the place and text for one more name.
    lists: Vec<(String, Vec<(String, Span)>)>,
    /// `use std::heap::List;`: the module, and the place of the name.
    single: Vec<(String, String, Span)>,
    /// The first part of each path and where its line ends.
    lines: Vec<(String, usize)>,
    /// Without any `use`: the start of the first declaration, with its comment.
    top: usize,
}

impl UsePlace {
    fn new(l: &Loader, i: usize) -> Option<UsePlace> {
        let m = &l.mods[i];
        let f = &l.files[m.file];
        let at = |s: &Span| s.start - f.base..s.end - f.base;
        let mut out = UsePlace { lists: Vec::new(), single: Vec::new(), lines: Vec::new(), top: 0 };
        for u in m.uses.iter().filter(|u| u.span.start >= f.base && u.span.end <= f.base + f.src.len()) {
            let span = at(&u.span);
            let first = if u.c_header.is_some() { "c".to_string() } else { u.path[0].0.clone() };
            // After the `;`, and after a comment on the same line.
            let semi = span.end + f.src[span.end..].find(';').map_or(0, |k| k + 1);
            let rest = f.src[semi..].split('\n').next().unwrap_or_default();
            let rest = rest.strip_suffix('\r').unwrap_or(rest);
            let alone = rest.trim().is_empty() || rest.trim_start().starts_with("//");
            out.lines.push((first, if alone { semi + rest.len() } else { semi }));
            if u.is_pub || u.glob || u.c_header.is_some() || u.alias.is_some() {
                continue;
            }
            match &u.items {
                Some(items) => {
                    let names = items.iter().map(|(n, a)| (n.0.clone(), at(&(n.1.start..a.as_ref().map_or(n.1.end, |a| a.1.end)))));
                    out.lists.push((joined(&u.path), names.collect()));
                }
                None => {
                    let (last, module) = u.path.split_last()?;
                    // (not `use std::math;`)
                    if !module.is_empty() && m.imports.contains_key(&last.0) {
                        out.single.push((joined(module), last.0.clone(), at(&last.1)));
                    }
                }
            }
        }
        if out.lines.is_empty() {
            let tokens = lexer::lex_loose(&f.src);
            let mut k = 0;
            while matches!((tokens.get(k), tokens.get(k + 1)), (Some((Token::Hash, _)), Some((Token::Bang, _)))) {
                k += 5;
            }
            let mut top = tokens.get(k).map_or(f.src.len(), |t| t.1.start);
            top = f.src[..top].rfind('\n').map_or(0, |n| n + 1);
            // The comment right above belongs to the declaration.
            while top > 0 {
                let line = f.src[..top - 1].rfind('\n').map_or(0, |n| n + 1);
                if !f.src[line..top].trim_start().starts_with("//") {
                    break;
                }
                top = line;
            }
            out.top = top;
        }
        Some(out)
    }

    /// The change that brings `path`: a name of a module (`item`), or a whole module.
    fn edit(&self, path: &str, item: bool) -> Edit {
        if let (true, Some((module, name))) = (item, path.rsplit_once("::")) {
            if let Some((_, names)) = self.lists.iter().find(|l| l.0 == module) {
                // Between its neighbours when the list is sorted, otherwise at the end.
                let sorted = names.len() > 1 && names.windows(2).all(|w| w[0].0 <= w[1].0);
                if let Some(next) = names.iter().find(|n| sorted && n.0.as_str() > name) {
                    return Edit { at: next.1.start..next.1.start, text: format!("{name}, ") };
                }
                let end = names.last().map_or(0, |n| n.1.end);
                return Edit { at: end..end, text: format!(", {name}") };
            }
            if let Some((_, old, at)) = self.single.iter().find(|s| s.0 == module) {
                return Edit { at: at.clone(), text: format!("{{{old}, {name}}}") };
            }
        }
        let first = path.split("::").next().unwrap_or(path);
        match self.lines.iter().rev().find(|l| l.0 == first).or(self.lines.last()) {
            Some(&(_, end)) => Edit { at: end..end, text: format!("\nuse {path};") },
            None => Edit { at: self.top..self.top, text: format!("use {path};\n\n") },
        }
    }
}
