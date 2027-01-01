//! Warnings for a `use` that nothing in the file needs, like Rust's `unused_imports`.
//!
//! The loader notes which names of every `use` the file writes (`Loader::open_uses`). Two
//! things are not seen by names alone:
//!
//! - A trait may be there for its methods (`use std::io::Read;` and `file.read(...)`), so a
//!   trait that is not named waits for the checker, which knows whose method a call means.
//! - A `use` also brings the file it names into the program (it is Rust's `mod` too). When
//!   that file does something nobody names (an `impl` of another file's trait for another
//!   file's type, a function for C, a test), the `use` is needed.

use std::collections::BTreeSet;

use super::*;

/// The place of the name of a method in a call.
pub type Site = (usize, usize);
/// The trait a call takes its method from, for the calls the checker knew: empty for a
/// method that is there without `use` (of the type itself, or of a `where`).
pub type Picked = HashMap<Site, BTreeSet<String>>;

/// The names of a `use` that the file does not write.
#[derive(Debug, Clone)]
pub struct OpenUse {
    /// The module (its number) and the whole declaration.
    module: usize,
    span: Span,
    /// The declaration has other names, which are used.
    some_used: bool,
    names: Vec<OpenName>,
    /// The traits whose methods, called anywhere, need the file that only this `use` brings.
    brings: Vec<String>,
}

#[derive(Debug, Clone)]
struct OpenName {
    text: String,
    span: Span,
    /// The traits this name brings: one, or all of the module for `*`.
    traits: Vec<String>,
    /// What the file would write for it.
    locals: Vec<String>,
    /// The tests, which are left out, write it.
    for_tests: bool,
}

/// What the loader leaves for `report`.
#[derive(Debug, Clone, Default)]
pub struct OpenUses {
    uses: Vec<OpenUse>,
    /// The method calls of every module, `x.read()` and `Type::make()`: the place and the name.
    calls: HashMap<usize, Vec<(Site, String)>>,
    /// The names written in the tests of every module, when `run` or `build` leaves them out.
    in_tests: HashMap<usize, HashSet<String>>,
}

impl OpenUses {
    /// Whether the checker should note whose methods are called.
    pub fn wait(&self) -> bool {
        self.uses.iter().any(|u| !u.brings.is_empty() || u.names.iter().any(|n| !n.traits.is_empty()))
    }
}

/// The names written in one file, as its `use` declarations need them.
#[derive(Default)]
pub struct Written {
    /// Names of items, module names, modules of `use m::*`, full names of generators.
    pub names: HashSet<String>,
    pub modules: HashSet<String>,
    pub globs: HashSet<String>,
    pub generators: HashSet<String>,
    /// Which `use m::*` a name comes from, with its full name.
    pub from_glob: HashMap<String, (String, String)>,
    pub calls: Vec<(Site, String)>,
}

pub fn plain_trait(tr: &str) -> &str {
    tr.trim_end_matches(crate::types::TRAIT_MARK)
}

/// `read` of `read[f64]` and of the names same_names.rs makes.
fn plain_method(name: &str) -> String {
    crate::same_names::plain(base_method_name(name))
}

/// The places of the `#[test]` functions, which `run` and `build` leave out: like in Rust,
/// what only they use is not used there.
pub(super) fn test_bodies(t: &[(Token, Span)]) -> Vec<Span> {
    let mut out = Vec::new();
    for (i, w) in t.windows(4).enumerate() {
        if !matches!(w, [(Token::Hash, _), (Token::LBracket, _), (Token::Ident(n), _), (Token::RBracket, _)] if n == "test") {
            continue;
        }
        let Some(open) = (i..t.len()).find(|&k| t[k].0 == Token::LBrace) else { continue };
        if let Some(end) = derive::closing(t, open) {
            out.push(w[0].1.start..t[end].1.end);
        }
    }
    out
}

/// The names in the code of a file that is only for tests: `#[test]` functions and what has
/// `#[cfg(test)]`. (As written: that code is left out before anything looks it up.)
fn names_in_tests(src: &str) -> HashSet<String> {
    let t = lexer::lex(src).unwrap_or_default();
    let word = |k: usize, name: &str| matches!(t.get(k), Some((Token::Ident(n), _)) if n == name);
    let is = |k: usize, token: Token| t.get(k).is_some_and(|x| x.0 == token);
    let mut out = HashSet::default();
    for i in (0..t.len()).filter(|&i| is(i, Token::Hash) && is(i + 1, Token::LBracket)) {
        let from = if word(i + 2, "test") && is(i + 3, Token::RBracket) {
            i + 4
        } else if word(i + 2, "cfg") && is(i + 3, Token::LParen) && word(i + 4, "test") && is(i + 5, Token::RParen) && is(i + 6, Token::RBracket) {
            i + 7
        } else {
            continue;
        };
        if is(from, Token::Use) {
            continue;
        }
        let Some(end) = (from..t.len()).find(|&k| matches!(t[k].0, Token::LBrace | Token::Semi)) else { continue };
        let end = if t[end].0 == Token::LBrace { derive::closing(&t, end).unwrap_or(end) } else { end };
        out.extend(t[from..=end].iter().filter_map(|x| if let Token::Ident(n) = &x.0 { Some(n.clone()) } else { None }));
    }
    out
}

impl Loader<'_> {
    /// The `use` declarations of the program's own files (not of the standard library or
    /// C headers) with names that the file does not write. `is_trait`: by the full name.
    pub(super) fn open_uses(&self, written: &mut HashMap<usize, Written>, is_trait: &dyn Fn(&str) -> bool) -> OpenUses {
        let mut uses = Vec::new();
        let mut in_tests = HashMap::default();
        let mut files: Vec<usize> = written.keys().copied().collect();
        files.sort();
        for i in files {
            let (m, w) = (&self.mods[i], &written[&i]);
            let before = uses.len();
            for u in m.uses.iter().filter(|u| !u.is_pub) {
                let path = u.path.iter().map(|p| p.0.as_str()).collect::<Vec<_>>().join("::");
                let mut names: Vec<OpenName> = Vec::new();
                let mut all = 1;
                if u.glob {
                    if !w.globs.contains(&path) {
                        let traits = w.from_glob.values().filter(|(g, full)| *g == path && is_trait(full)).map(|x| x.1.clone()).collect();
                        names.push(OpenName { text: format!("{path}::*"), span: u.span.clone(), traits, locals: w.from_glob.iter().filter(|(_, g)| g.0 == path).map(|x| x.0.clone()).collect(), for_tests: false });
                    }
                } else if let Some(items) = &u.items {
                    all = items.len();
                    for (name, alias) in items {
                        let local = alias.as_ref().unwrap_or(name);
                        names.extend(self.open_item(i, w, &format!("{path}::{}", name.0), local, name.0.clone(), name.1.start..local.1.end, is_trait));
                    }
                } else {
                    let local = u.alias.as_ref().unwrap_or(&u.path[u.path.len() - 1]);
                    let text = u.c_header.as_ref().map_or(path.clone(), |h| format!("c \"{}\"", h.0));
                    if m.aliases.get(&local.0).is_some_and(|a| a.1 == local.1) {
                        if !w.modules.contains(&local.0) {
                            names.push(OpenName { text, span: u.span.clone(), traits: Vec::new(), locals: vec![local.0.clone()], for_tests: false });
                        }
                    } else {
                        names.extend(self.open_item(i, w, &path, local, text, u.span.clone(), is_trait));
                    }
                }
                if !names.is_empty() {
                    uses.push(OpenUse { module: i, span: u.span.clone(), some_used: names.len() < all, names, brings: Vec::new() });
                }
            }
            if tests() == Tests::LeaveOut && uses.len() > before {
                let words = names_in_tests(&self.files[m.file].src);
                for u in &mut uses[before..] {
                    for n in &mut u.names {
                        n.for_tests = n.locals.iter().any(|l| words.contains(l));
                    }
                }
                in_tests.insert(i, words);
            }
        }
        self.keep_needed_files(&mut uses);
        OpenUses { uses, in_tests, calls: written.iter_mut().map(|(i, w)| (*i, std::mem::take(&mut w.calls))).collect() }
    }

    /// One item of a `use`, when the file does not write its name.
    #[allow(clippy::too_many_arguments)]
    fn open_item(&self, i: usize, w: &Written, full: &str, local: &Spanned<String>, text: String, span: Span, is_trait: &dyn Fn(&str) -> bool) -> Option<OpenName> {
        // (a trait and its generator may come from two declarations under one name)
        let item = self.mods[i].imports.get(&local.0).is_some_and(|x| x.0 == full);
        if item && w.names.contains(&local.0) || w.generators.contains(full) {
            return None;
        }
        let real = chase(&self.reexports, full);
        Some(OpenName { text, span, traits: if item && is_trait(&real) { vec![real] } else { Vec::new() }, locals: vec![local.0.clone()], for_tests: false })
    }

    /// Takes out the declarations whose file would be missing in the program.
    fn keep_needed_files(&self, uses: &mut Vec<OpenUse>) {
        let reach = |from: usize, without: &[(usize, Span)]| {
            let mut seen = HashSet::from_iter([from]);
            let mut todo = vec![from];
            while let Some(f) = todo.pop() {
                for (a, span, to) in &self.links {
                    if *a == f && !without.iter().any(|w| w.0 == f && w.1 == *span) && seen.insert(*to) {
                        todo.push(*to);
                    }
                }
            }
            seen
        };
        let whole: Vec<(usize, Span)> = uses.iter().filter(|u| !u.some_used).map(|u| (u.module, u.span.clone())).collect();
        let kept = reach(0, &whole);
        let module_of = |full: &str| full.rsplit_once("::").and_then(|(m, _)| self.by_module.get(m)).copied();
        uses.retain_mut(|u| {
            let Some(target) = self.links.iter().find(|l| l.0 == u.module && l.1 == u.span).map(|l| l.2) else { return true };
            if u.some_used || kept.contains(&target) || !kept.contains(&u.module) {
                return true;
            }
            for lost in reach(target, &[]).into_iter().filter(|m| !kept.contains(m)) {
                let Some(p) = &self.mods[lost].program else { continue };
                let gone = |name: &str| module_of(name).is_some_and(|m| !kept.contains(&m));
                if !self.mods[lost].tests.is_empty() || !p.global_asm.is_empty() || p.globals.iter().any(|g| g.export) || p.funcs.iter().any(|f| f.export || f.panic_handler || f.test.is_some()) {
                    return false;
                }
                // (who uses `impl AsRef<Path> for string` has a `Path`, so the file is there anyway)
                let names_gone = |t: &str| t.split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':').any(gone);
                let args_gone = |imp: &ImplBlock| imp.target_args.iter().chain(&imp.trait_args).any(|a| names_gone(&type_expr_text(&a.0)));
                for imp in p.impls.iter().filter(|imp| !names_gone(&imp.target.0) && !args_gone(imp)) {
                    match &imp.trait_name {
                        Some((t, _)) if gone(plain_trait(t)) => u.brings.push(plain_trait(t).to_string()),
                        _ => return false,
                    }
                }
            }
            true
        });
    }
}

/// The names of the methods (and constants) of every trait, by its full name.
pub fn trait_methods(p: &Program) -> HashMap<String, Vec<String>> {
    p.traits.iter().map(|t| (plain_trait(&t.name.0).to_string(), t.methods.iter().map(|m| plain_method(&m.func.name.0)).collect())).collect()
}

/// The warnings, when the checker knows whose methods the calls mean. `methods`: see
/// `trait_methods`.
pub fn report(open: &OpenUses, picked: &Picked, methods: &HashMap<String, Vec<String>>) -> Vec<Diag> {
    // A call the checker did not look up as a method (`i32::make()`, the body of a generic
    // function that nothing calls) counts for every trait with a method of the name.
    let called = |module: Option<usize>, tr: &String| {
        let sites = open.calls.iter().filter(|(m, _)| module.is_none_or(|x| x == **m)).flat_map(|(_, c)| c);
        sites.into_iter().any(|(at, name)| match picked.get(at) {
            Some(traits) => traits.contains(tr),
            None => methods.get(tr).is_some_and(|m| m.contains(&plain_method(name))),
        })
    };
    let mut out = Vec::new();
    for u in &open.uses {
        if u.brings.iter().any(|t| called(None, t)) {
            continue;
        }
        let names: Vec<&OpenName> = u.names.iter().filter(|n| !n.traits.iter().any(|t| called(Some(u.module), t))).collect();
        let words = open.in_tests.get(&u.module);
        let for_tests = |n: &&OpenName| n.for_tests || words.is_some_and(|w| n.traits.iter().filter_map(|t| methods.get(t)).flatten().any(|m| w.contains(m)));
        let tested = names.iter().filter(|n| for_tests(n)).count();
        let whole = !u.some_used && names.len() == u.names.len() && (tested == 0 || tested == names.len());
        let text = |n: &OpenName| format!("`{}`", n.text);
        if whole && !names.is_empty() {
            let all: Vec<String> = names.iter().map(|n| text(n)).collect();
            let mut d = Diag::new(u.span.clone(), format!("unused `use`: {}", all.join(", ")));
            if tested > 0 {
                d.label("only the tests need it");
                d.help("write `#[cfg(test)]` before this `use`");
            } else {
                d.label("nothing in this file needs it");
                d.help("remove this `use`");
            }
            out.push(d);
        } else {
            for n in names {
                let mut d = Diag::new(n.span.clone(), format!("unused `use`: {}", text(n)));
                if for_tests(&n) {
                    d.label("only the tests need it");
                    d.help(format!("move {} to a `use` of its own with `#[cfg(test)]` before it", text(n)));
                } else {
                    d.label("nothing in this file needs it");
                    d.help(format!("remove {} from the braces", text(n)));
                }
                out.push(d);
            }
        }
    }
    out.sort_by_key(|d| d.span.start);
    out
}

