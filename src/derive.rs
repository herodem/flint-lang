//! `#[derive(Name)]`, the generators behind it (`#[deriveMacro(Name)]`) and
//! `quote { }`, like Rust's procedural derive macros.
//!
//! Everything happens to the tokens of a file, before it is parsed. A generator is an
//! ordinary Flint function `pub own TokenStream fn name(TokenStream input)`. A small
//! program is made that calls the generators the project needs (`run_generators`); it is
//! loaded and checked like any other and runs in the interpreter. The code they give back
//! is written out as a file of its own (`Generated`), which belongs to the module with the
//! `derive`, so that every part of it has a place of its own; messages about it are moved
//! to the code it was made from (`Project::resolve`).
//!
//! The compiler knows only the module `std::procMacro` (what `quote` calls and how tokens
//! are handed over), nothing about what the generators make.

use super::*;

/// `#[deriveMacro(Serialize, attributes(serde))]` before a function.
#[derive(Clone)]
pub(super) struct Generator {
    /// The name for `#[derive(...)]`.
    name: String,
    /// The names of attributes it reads (`serde`).
    attributes: Vec<String>,
    func: Spanned<String>,
}

/// Where the code of a generated file comes from.
#[derive(Clone)]
pub struct Origin {
    /// `Serialize`
    pub derive: String,
    /// The name in `#[derive(...)]`.
    pub call: Span,
    /// The tokens of the file (offsets like in every span) that were taken over from the
    /// program, with their places there.
    pub tokens: Vec<(Span, Span)>,
}

/// One generator to run.
pub(super) struct Job {
    module: usize,
    derive: String,
    call: Span,
    /// The module and the function.
    target: (String, String),
    tokens: Vec<String>,
    places: Vec<usize>,
}

/// Why the generators did not run.
enum Failed {
    /// The module needs a generator that needs the module itself.
    Cycle,
    /// The mistakes, found and kept in `errors`.
    Told,
}

type Tokens = Vec<(Token, Span)>;

/// The tokens go to a generator (and a `quote` to `quoteParts`) as short texts: the kind,
/// `+` when the next one follows without a space, and the token.
fn token_text(t: &Token, src: &str, joint: bool) -> String {
    let (kind, text) = match t {
        Token::LParen | Token::LBrace | Token::LBracket => ('(', src.to_string()),
        Token::RParen | Token::RBrace | Token::RBracket => (')', src.to_string()),
        Token::Str(s) => ('l', text_literal(s)),
        Token::Int(_) | Token::Float(_) | Token::Char(_) | Token::Byte(_) | Token::Lifetime(_) => ('l', src.to_string()),
        _ if src.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => ('i', src.to_string()),
        // A whole path from the start (`::std::json::Value`), already read as one name.
        Token::Ident(_) => ('i', src.to_string()),
        _ => ('p', src.to_string()),
    };
    format!("{kind}{}{text}", if joint && kind == 'p' { '+' } else { '-' })
}

/// A text literal with only the escapes `\"`, `\\`, `\n` and `\xNN`.
fn text_literal(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 32 || c as u32 == 127 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The index of the bracket that closes the one at `i`.
pub(super) fn closing(t: &[(Token, Span)], i: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (k, (tok, _)) in t.iter().enumerate().skip(i) {
        match tok {
            Token::LParen | Token::LBrace | Token::LBracket => depth += 1,
            Token::RParen | Token::RBrace | Token::RBracket => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_ident(t: Option<&(Token, Span)>, name: &str) -> bool {
    matches!(t, Some((Token::Ident(n), _)) if n == name)
}

/// The attribute `#[...]` at `i`: the index of its `]`.
fn attribute_at(t: &[(Token, Span)], i: usize) -> Option<usize> {
    if matches!(t.get(i), Some((Token::Hash, _))) && matches!(t.get(i + 1), Some((Token::LBracket, _))) {
        return closing(t, i + 1);
    }
    None
}

/// `quote { code #(value) }` becomes `::std::procMacro::quoteParts(["i-code", "#"], value)`.
/// `text` gives the source of a token.
pub(super) fn lower_quotes(t: Tokens, text: &dyn Fn(&Span) -> String, errors: &mut Vec<Diag>) -> Tokens {
    if !t.windows(2).any(|w| is_ident(w.first(), "quote") && w[1].0 == Token::LBrace) {
        return t;
    }
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        let is_quote = is_ident(t.get(i), "quote")
            && matches!(t.get(i + 1), Some((Token::LBrace, _)))
            && !matches!(i.checked_sub(1).map(|p| &t[p].0), Some(Token::Struct | Token::Enum | Token::Trait | Token::Fn | Token::Dot | Token::ColonColon));
        if !is_quote {
            out.push(t[i].clone());
            i += 1;
            continue;
        }
        let word = t[i].1.clone();
        let open = t[i + 1].1.clone();
        let Some(end) = closing(&t, i + 1) else {
            let mut d = Diag::new(open, "this `quote { ... }` is not closed");
            d.help("the brackets inside `quote` must fit together");
            errors.push(d);
            return out;
        };
        let close = t[end].1.clone();
        for tok in [Token::ColonColon, Token::Ident("std".into()), Token::ColonColon, Token::Ident("procMacro".into()), Token::ColonColon, Token::Ident("quoteParts".into())] {
            out.push((tok, word.clone()));
        }
        out.push((Token::LParen, open.clone()));
        out.push((Token::LBracket, open.clone()));
        let mut values: Vec<Tokens> = Vec::new();
        let mut k = i + 2;
        while k < end {
            let (tok, span) = &t[k];
            if *tok == Token::Hash && matches!(t.get(k + 1), Some((Token::LParen, _))) {
                let stop = closing(&t, k + 1).unwrap_or(end);
                if stop == k + 2 {
                    let mut d = Diag::new(span.start..t[stop].1.end, "`#()` puts nothing into the code");
                    d.help("write the value in the parentheses: `#(name)`");
                    errors.push(d);
                }
                out.push((Token::Str("#".into()), span.clone()));
                values.push(lower_quotes(t[k + 2..stop].to_vec(), text, errors));
                k = stop + 1;
            } else {
                let hole = matches!((t.get(k + 1), t.get(k + 2)), (Some((Token::Hash, _)), Some((Token::LParen, _))));
                let joint = !hole && k + 1 < end && t[k + 1].1.start == span.end;
                out.push((Token::Str(token_text(tok, &text(span), joint)), span.clone()));
                k += 1;
            }
            out.push((Token::Comma, span.clone()));
        }
        out.push((Token::RBracket, close.clone()));
        for v in values {
            let at = v.first().map(|x| x.1.clone()).unwrap_or(close.clone());
            out.push((Token::Comma, at));
            out.extend(v);
        }
        out.push((Token::RParen, close));
        i = end + 1;
    }
    out
}

/// `compileError("text");` between the items of a file is an error with this text (like
/// Rust's `compile_error!`): how a generator reports a mistake.
pub(super) fn take_compile_errors(t: Tokens, errors: &mut Vec<Diag>) -> Tokens {
    if !t.iter().any(|x| matches!(&x.0, Token::Ident(n) if n == "compileError")) {
        return t;
    }
    let mut out = Vec::with_capacity(t.len());
    let mut depth = 0i32;
    let mut i = 0;
    while i < t.len() {
        match &t[i].0 {
            Token::LBrace | Token::LParen | Token::LBracket => depth += 1,
            Token::RBrace | Token::RParen | Token::RBracket => depth -= 1,
            Token::Ident(n) if n == "compileError" && depth == 0 => {
                if let (Some((Token::LParen, _)), Some((Token::Str(msg), _)), Some((Token::RParen, _)), Some((Token::Semi, end))) = (t.get(i + 1), t.get(i + 2), t.get(i + 3), t.get(i + 4)) {
                    errors.push(Diag::new(t[i].1.start..end.end, msg.clone()));
                    i += 5;
                    continue;
                }
            }
            _ => {}
        }
        out.push(t[i].clone());
        i += 1;
    }
    out
}

/// Whether the tokens declare an item with this name.
fn declares(t: &[(Token, Span)], name: &str) -> bool {
    t.windows(2).any(|w| {
        matches!(&w[1].0, Token::Ident(n) if n == name)
            && (matches!(&w[0].0, Token::Struct | Token::Enum | Token::Trait | Token::Fn | Token::Type) || is_ident(w.first(), "union"))
    })
}

impl Loader<'_> {
    /// The source text of a token of any file, also a generated one.
    pub(super) fn token_source(&self, s: &Span) -> String {
        let real = self.files.iter().map(|f| (f.base, &f.src));
        let made = self.generated.iter().map(|g| (g.0.base, &g.0.src));
        let f = real.chain(made).filter(|(b, _)| *b <= s.start).max_by_key(|(b, _)| *b);
        f.and_then(|(b, src)| src.get(s.start - b..s.end - b)).unwrap_or_default().to_string()
    }

    /// `::shapes::Describe`: a name with its whole path from the start (from the project
    /// folder, or `::std`), which needs no `use`. The module is loaded, the path becomes one name.
    pub(super) fn root_paths(&mut self, i: usize, t: Tokens) -> Tokens {
        if !t.iter().any(|x| x.0 == Token::ColonColon) {
            return t;
        }
        let mut out: Tokens = Vec::with_capacity(t.len());
        let mut k = 0;
        while k < t.len() {
            // `List<i32>::new` goes on after a type; a path from the start does not
            // (`impl<T> ::shapes::Describe for`: after the parameters of an `impl` it does).
            let after_type = match out.last() {
                Some((Token::Ident(_) | Token::RBracket, _)) => true,
                Some((Token::Gt, _)) => !self.after_impl_params(&out),
                // `(Human as Pilot)::make()`
                Some((Token::RParen, _)) => ends_with_as(&out),
                _ => false,
            };
            if t[k].0 != Token::ColonColon || after_type || !matches!(t.get(k + 1), Some((Token::Ident(_), _))) {
                out.push(t[k].clone());
                k += 1;
                continue;
            }
            let start = t[k].1.start;
            let mut segs: Vec<Spanned<String>> = Vec::new();
            let mut j = k;
            while let (Some((Token::ColonColon, _)), Some(next)) = (t.get(j), t.get(j + 1)) {
                match next {
                    (Token::Ident(n), s) => segs.push((n.clone(), s.clone())),
                    // (a function may be called `copy`, though it is a keyword)
                    (Token::Copy, s) if segs.len() > 1 => segs.push(("copy".into(), s.clone())),
                    _ => break,
                }
                j += 2;
            }
            match self.root_module(i, &segs) {
                Some((n, module)) if n < segs.len() => {
                    out.push((Token::Ident(format!("{module}::{}", segs[n].0)), start..segs[n].1.end));
                    k += 2 * (n + 1);
                }
                Some((_, module)) => {
                    let mut d = Diag::new(start..segs.last().unwrap().1.end, format!("`::{module}` is a module"));
                    d.help(format!("name something in it: `::{module}::Name`"));
                    self.errors.push(d);
                    k = j;
                }
                None => k = j,
            }
        }
        out
    }

    /// Whether the last `>` ends the parameters of `impl<...>`.
    fn after_impl_params(&self, t: &[(Token, Span)]) -> bool {
        let mut depth = 0i32;
        for k in (0..t.len()).rev() {
            match t[k].0 {
                Token::Gt => depth += 1,
                Token::Lt => {
                    depth -= 1;
                    if depth == 0 {
                        return k > 0 && t[k - 1].0 == Token::Impl;
                    }
                }
                Token::Semi | Token::LBrace | Token::RBrace => return false,
                _ => {}
            }
        }
        false
    }

    /// The module a whole path starts with: how many names it takes and its full name.
    pub(super) fn root_module(&mut self, i: usize, segs: &[Spanned<String>]) -> Option<(usize, String)> {
        let whole = segs[0].1.start..segs.last().unwrap().1.end;
        let u = |n: usize| UseDecl { path: segs[..n].to_vec(), items: None, alias: None, span: whole.clone(), c_header: None, is_pub: false, glob: false };
        let names: Vec<&str> = segs.iter().map(|s| s.0.as_str()).collect();
        // The longest part of the path that is a file.
        let is_std = names[0] == "std";
        let dir = if is_std { self.std_dir.clone()? } else { self.root.clone() };
        let rest = if is_std { &names[1..] } else { &names[..] };
        let mapped = !is_std && MODULE_MAP.lock().is_ok_and(|m| m.contains_key(names[0]));
        let n = if mapped { Some(1) } else { (1..=rest.len()).rev().find(|&n| dir.join(rest[..n].join("/")).with_extension("fl").is_file()) };
        let Some(n) = n else {
            let mut d = Diag::new(whole, format!("no module for the path `::{}`", names.join("::")));
            d.help("a path that starts with `::` goes from the folder of the main file (`::shapes::Circle` is `Circle` of `shapes.fl`), or from `::std`");
            self.errors.push(d);
            return None;
        };
        let n = if is_std { n + 1 } else { n };
        let before = self.errors.len();
        let module = names[..n].join("::");
        // Loaded like by `use`, but no name of this file stands for it.
        self.resolve_use_as(i, &u(n), false);
        (self.errors.len() == before).then_some((n, module))
    }

    /// Takes `#[deriveMacro(Name, attributes(a, b))]` off the functions of a file.
    pub(super) fn take_generators(&mut self, i: usize, t: Tokens) -> Tokens {
        if !t.iter().any(|x| matches!(&x.0, Token::Ident(n) if n == "deriveMacro")) {
            return t;
        }
        let mut out = Vec::with_capacity(t.len());
        let mut k = 0;
        while k < t.len() {
            let Some(end) = attribute_at(&t, k).filter(|_| is_ident(t.get(k + 2), "deriveMacro")) else {
                out.push(t[k].clone());
                k += 1;
                continue;
            };
            let span = t[k].1.start..t[end].1.end;
            match self.read_generator(&t[k + 3..end], &t[end + 1..], &span) {
                Ok(g) => {
                    if let Some(old) = self.mods[i].generators.iter().find(|o| o.name == g.name) {
                        let mut d = Diag::new(span, format!("this file has two generators for `{}`", g.name));
                        d.note(old.func.1.clone(), "the first one");
                        self.errors.push(d);
                    } else {
                        self.mods[i].generators.push(g);
                    }
                }
                Err(d) => self.errors.push(d),
            }
            k = end + 1;
        }
        out
    }

    /// `args`: `(Name, attributes(a, b))`; `after`: the function.
    fn read_generator(&self, args: &[(Token, Span)], after: &[(Token, Span)], span: &Span) -> Result<Generator, Diag> {
        let bad = || {
            let mut d = Diag::new(span.clone(), "wrong form of `#[deriveMacro(...)]`");
            d.help("write `#[deriveMacro(Name)]`, or with the attributes it reads `#[deriveMacro(Name, attributes(name))]`");
            d
        };
        let (Some((Token::LParen, _)), Some((Token::Ident(name), _))) = (args.first(), args.get(1)) else { return Err(bad()) };
        let mut attributes = Vec::new();
        match args.get(2) {
            Some((Token::RParen, _)) if args.len() == 3 => {}
            Some((Token::Comma, _)) if is_ident(args.get(3), "attributes") && matches!(args.get(4), Some((Token::LParen, _))) => {
                let mut k = 5;
                while let Some((Token::Ident(a), at)) = args.get(k) {
                    if matches!(a.as_str(), "derive" | "deriveMacro") || crate::parser::ATTRIBUTES.contains(&a.as_str()) {
                        return Err(Diag::new(at.clone(), format!("`{a}` is an attribute of the language, so a generator cannot have it")));
                    }
                    attributes.push(a.clone());
                    k += 1;
                    if matches!(args.get(k), Some((Token::Comma, _))) {
                        k += 1;
                    }
                }
                if args.len() != k + 2 || args[k].0 != Token::RParen || args[k + 1].0 != Token::RParen {
                    return Err(bad());
                }
            }
            _ => return Err(bad()),
        }
        // `pub own TokenStream fn deriveName(TokenStream input) {`
        let f = after.iter().position(|x| x.0 == Token::Fn);
        let func = match f.and_then(|f| after.get(f + 1).map(|x| (f, x))) {
            Some((f, (Token::Ident(n), at)))
                if matches!(after[0].0, Token::Pub)
                    && after[1].0 == Token::Own
                    && !after[..f].iter().any(|x| matches!(x.0, Token::LBrace | Token::Semi))
                    && matches!(after.get(f + 2), Some((Token::LParen, _))) =>
            {
                (n.clone(), at.clone())
            }
            _ => {
                let mut d = Diag::new(span.clone(), "`#[deriveMacro(...)]` is written before a function that makes code");
                d.help(format!("its form is `pub own TokenStream fn derive{name}(TokenStream input) {{ ... }}`"));
                return Err(d);
            }
        };
        Ok(Generator { name: name.clone(), attributes, func })
    }

    /// The generator with the full name `std::serde::Serialize`, also through `pub use`.
    fn generator(&self, full: &str) -> Option<(usize, usize)> {
        let full = chase(&self.generator_reexports, full);
        let (m, n) = full.rsplit_once("::")?;
        let &j = self.by_module.get(m)?;
        self.mods[j].generators.iter().position(|g| g.name == n).map(|g| (j, g))
    }

    /// The generator a glob (`use shapes::*;`, the prelude) brings under this name.
    fn globbed_generator(&self, module: &str, name: &str, seen: &mut HashSet<String>) -> Option<(usize, usize)> {
        if !seen.insert(module.to_string()) {
            return None;
        }
        self.generator(&format!("{module}::{name}")).or_else(|| self.glob_exports.get(module)?.iter().find_map(|m| self.globbed_generator(m, name, seen)))
    }

    /// Generators and items have names of their own (as in Rust): `use std::serde::Serialize;`
    /// brings the trait and the generator. A `use` of a generator alone does not bring its
    /// module into the program: it runs only while compiling.
    pub(super) fn split_generators(&mut self) {
        let clashes = std::mem::take(&mut self.clashes);
        if self.mods.iter().all(|m| m.generators.is_empty()) {
            self.errors.extend(clashes.into_iter().map(|c| c.3));
            return;
        }
        for (key, full) in std::mem::take(&mut self.pub_clashes) {
            let only = |l: &Self, f: &str| l.generator(f).is_some() && !l.is_item(f);
            if only(self, &full) {
                self.generator_reexports.insert(key, full);
            } else if only(self, &self.reexports[&key]) {
                let to = self.reexports.insert(key.clone(), full).unwrap();
                self.generator_reexports.insert(key, to);
            }
        }
        loop {
            let found: Vec<String> = self
                .reexports
                .iter()
                .filter(|(_, to)| self.generator(to).is_some() && !self.is_item(to))
                .map(|(k, _)| k.clone())
                .collect();
            if found.is_empty() {
                break;
            }
            for k in found {
                let to = self.reexports.remove(&k).unwrap();
                self.generator_reexports.insert(k, to);
            }
        }
        let mut second: Vec<(usize, String)> = Vec::new();
        for (i, local, full, d) in clashes {
            let old = self.mods[i].imports[&local.0].clone();
            let only = |l: &Self, f: &str| l.generator(f).is_some() && !l.is_item(f);
            if only(self, &full) {
                self.mods[i].generator_imports.insert(local.0.clone(), full);
                second.push((i, local.0));
            } else if only(self, &old.0) {
                self.mods[i].generator_imports.insert(local.0.clone(), old.0);
                second.push((i, local.0.clone()));
                self.mods[i].imports.insert(local.0, (full, local.1));
            } else {
                self.errors.push(d);
            }
        }
        for i in 0..self.mods.len() {
            let imports: Vec<(String, String)> = self.mods[i].imports.iter().map(|(l, (f, _))| (l.clone(), f.clone())).collect();
            let mut some = second.iter().any(|s| s.0 == i);
            for (local, full) in imports {
                if self.generator(&full).is_none() {
                    continue;
                }
                if !self.is_item(&full) {
                    self.mods[i].imports.remove(&local);
                    some = true;
                }
                self.mods[i].generator_imports.insert(local, full);
            }
            if !some {
                continue;
            }
            // A `use` that brought only generators.
            let mut free: Vec<Span> = Vec::new();
            for u in &self.mods[i].uses {
                let names: Vec<&str> = u.path.iter().map(|p| p.0.as_str()).collect();
                let fulls: Vec<String> = match &u.items {
                    Some(items) => items.iter().map(|(n, _)| format!("{}::{}", names.join("::"), n.0)).collect(),
                    None => vec![names.join("::")],
                };
                if !u.glob && u.c_header.is_none() && fulls.iter().all(|f| self.generator(f).is_some() && !self.is_item(f)) {
                    free.push(u.span.clone());
                }
            }
            let mut dropped = Vec::new();
            self.links.retain(|(from, span, to)| {
                let out = *from == i && free.contains(span);
                if out {
                    dropped.push(*to);
                }
                !out
            });
            for to in dropped {
                if !self.links.iter().any(|(f, _, t)| *f == i && *t == to) {
                    self.mods[i].deps.retain(|d| *d != to);
                }
            }
        }
    }

    /// Whether a full name is an item (and not only a generator).
    fn is_item(&self, full: &str) -> bool {
        let full = chase(&self.reexports, full);
        let Some((m, n)) = full.rsplit_once("::") else { return true };
        match self.by_module.get(m) {
            Some(&j) => declares(&self.mods[j].tokens, n),
            None => true,
        }
    }

    /// The modules that the main file reaches.
    pub(super) fn live(&self) -> HashSet<usize> {
        let mut seen = HashSet::from_iter([0]);
        let mut todo = vec![0];
        while let Some(i) = todo.pop() {
            for &d in &self.mods[i].deps {
                if seen.insert(d) {
                    todo.push(d);
                }
            }
        }
        seen
    }

    /// Runs the generators of every `#[derive(...)]` and adds their code, until none is left.
    pub(super) fn expand_derives(&mut self) {
        for _ in 0..64 {
            self.split_generators();
            let mut live: Vec<usize> = self.live().into_iter().collect();
            // Files with generators alone are not part of the program; their mistakes are
            // found when the generators run.
            let unused: Vec<Span> = (0..self.mods.len()).filter(|i| !live.contains(i)).map(|i| &self.files[self.mods[i].file]).map(|f| f.base..f.base + f.src.len() + 1).collect();
            self.errors.retain(|d| !unused.iter().any(|u| u.contains(&d.span.start)));
            live.sort();
            let mut jobs = Vec::new();
            for i in live {
                self.take_derives(i, &mut jobs);
            }
            if self.loose() {
                self.errors.clear();
            }
            if jobs.is_empty() || !self.errors.is_empty() {
                return;
            }
            let codes = match self.run_generators(&jobs) {
                Ok(c) => c,
                Err(Failed::Told) => return,
                // Perhaps only because the generators of several modules run together.
                Err(Failed::Cycle) => {
                    let mut codes = vec![String::new(); jobs.len()];
                    let mut targets: Vec<String> = jobs.iter().map(|j| j.target.0.clone()).collect();
                    targets.dedup();
                    for t in targets {
                        let (at, some): (Vec<usize>, Vec<Job>) = {
                            let mut at = Vec::new();
                            let mut some = Vec::new();
                            for (k, j) in jobs.iter().enumerate().filter(|(_, j)| j.target.0 == t) {
                                at.push(k);
                                some.push(Job { module: j.module, derive: j.derive.clone(), call: j.call.clone(), target: j.target.clone(), tokens: j.tokens.clone(), places: j.places.clone() });
                            }
                            (at, some)
                        };
                        match self.run_generators(&some) {
                            Ok(c) => at.into_iter().zip(c).for_each(|(k, c)| codes[k] = c),
                            Err(Failed::Told) => return,
                            Err(Failed::Cycle) => {
                                let j = &some[0];
                                let mut d = Diag::new(j.call.clone(), format!("the generator of `{}` cannot run: the file `{}` with it needs itself to be compiled first", j.derive, self.module_file(&t)));
                                d.help("move the generator to a file that uses none of its own `#[derive(...)]`");
                                self.errors.push(d);
                                return;
                            }
                        }
                    }
                    codes
                }
            };
            for (job, code) in jobs.iter().zip(codes) {
                self.add_generated(job, &code);
            }
            self.scan_new();
        }
        self.errors.push(Diag::new(0..0, "the generators of `#[derive(...)]` keep making structs with more `#[derive(...)]`"));
    }

    fn module_file(&self, module: &str) -> String {
        file_name(&self.files, &self.by_module, module)
    }

    /// Takes the `#[derive(...)]` of a file out of its tokens, with the attributes that
    /// belong to the generators.
    pub(super) fn take_derives(&mut self, i: usize, jobs: &mut Vec<Job>) {
        let t = &self.mods[i].tokens;
        if !t.windows(2).any(|w| w[0].0 == Token::LBracket) {
            return;
        }
        let t = std::mem::take(&mut self.mods[i].tokens);
        let mut out: Tokens = Vec::with_capacity(t.len());
        let mut k = 0;
        while k < t.len() {
            if t[k].0 != Token::Hash || attribute_at(&t, k).is_none() {
                // Over the bodies of functions and other brackets.
                let end = match t[k].0 {
                    Token::LBrace | Token::LParen | Token::LBracket => closing(&t, k).unwrap_or(k),
                    _ => k,
                };
                out.extend_from_slice(&t[k..=end]);
                k = end + 1;
                continue;
            }
            // All attributes before one item.
            let mut attrs: Vec<(usize, usize)> = Vec::new();
            let mut at = k;
            while let Some(end) = attribute_at(&t, at) {
                attrs.push((at, end));
                at = end + 1;
            }
            let derives: Vec<(usize, usize)> = attrs.iter().filter(|(a, _)| is_ident(t.get(a + 2), "derive")).cloned().collect();
            if derives.is_empty() {
                out.extend_from_slice(&t[k..at]);
                k = at;
                continue;
            }
            let span = t[derives[0].0].1.start..t[derives[0].1].1.end;
            // The item: `pub copy struct Name ... { ... }`, `enum Name { ... } = Default;`
            let mut head = at;
            while matches!(t.get(head), Some((Token::Pub | Token::Copy, _))) {
                head += 1;
            }
            let is_enum = matches!(t.get(head), Some((Token::Enum, _)));
            let body = (head..t.len()).find(|&x| matches!(t[x].0, Token::LBrace | Token::Semi)).filter(|&x| t[x].0 == Token::LBrace);
            let end = body.and_then(|b| closing(&t, b));
            let (Some(mut end), Some(body), true) = (end, body, is_enum || matches!(t.get(head), Some((Token::Struct, _)))) else {
                let mut d = Diag::new(span, "`#[derive(...)]` is written before a struct or an enum");
                d.help("e.g. `#[derive(Serialize)] struct Player { ... }`");
                self.errors.push(d);
                k = at;
                continue;
            };
            if is_enum && matches!(t.get(end + 1), Some((Token::Eq, _))) {
                while end + 1 < t.len() && t[end].0 != Token::Semi {
                    end += 1;
                }
            }
            // The tokens for the generators: everything but the `derive`s.
            let given: Tokens = attrs.iter().filter(|a| !derives.contains(a)).flat_map(|a| t[a.0..=a.1].iter()).chain(&t[at..=end]).cloned().collect();
            let mut known: Vec<String> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            for d in &derives {
                for (name, call) in self.derive_names(&t[d.0 + 3..d.1], &span) {
                    let Some((m, g)) = self.find_generator(i, &name, &call) else { continue };
                    if names.contains(&name) {
                        self.errors.push(Diag::new(call, format!("`{name}` is in `derive` twice")));
                        continue;
                    }
                    names.push(name.clone());
                    let gen = self.mods[m].generators[g].clone();
                    known.extend(gen.attributes);
                    let module = self.files[self.mods[m].file].module.clone();
                    if self.active.contains(&module) {
                        self.cycle = true;
                        self.errors.push(Diag::new(call, format!("the generator of `{name}` needs this file itself")));
                        continue;
                    }
                    let mut tokens = Vec::new();
                    let mut places = Vec::new();
                    for (x, (tok, s)) in given.iter().enumerate() {
                        let joint = given.get(x + 1).is_some_and(|n| n.1.start == s.end);
                        tokens.push(token_text(tok, &self.token_source(s), joint));
                        places.extend([s.start, s.end]);
                    }
                    jobs.push(Job { module: i, derive: name, call, target: (module, gen.func.0), tokens, places });
                }
            }
            // The struct stays without what only the generators read.
            let mut x = k;
            while x <= end {
                let Some(e) = attribute_at(&t, x) else {
                    out.push(t[x].clone());
                    x += 1;
                    continue;
                };
                let name = match &t[x + 2] {
                    (Token::Ident(n), s) => Some((n.clone(), s.clone())),
                    _ => None,
                };
                match name {
                    _ if derives.iter().any(|d| d.0 == x) => {}
                    Some((n, _)) if known.contains(&n) => {}
                    Some((n, s)) if x > body => {
                        let mut d = Diag::new(s, format!("unknown attribute `{n}`"));
                        d.help(if known.is_empty() {
                            format!("`#[derive({})]` reads no attributes", names.join(", "))
                        } else {
                            format!("`#[derive({})]` knows {}", names.join(", "), known.iter().map(|k| format!("`#[{k}(...)]`")).collect::<Vec<_>>().join(", "))
                        });
                        if self.errors.is_empty() {
                            self.errors.push(d);
                        }
                    }
                    _ => out.extend_from_slice(&t[x..=e]),
                }
                x = e + 1;
            }
            k = end + 1;
        }
        self.mods[i].tokens = out;
    }

    /// The names in `(Serialize, shapes::Describe)`.
    fn derive_names(&mut self, t: &[(Token, Span)], whole: &Span) -> Vec<Spanned<String>> {
        let mut out = Vec::new();
        let inner = match t {
            [(Token::LParen, _), inner @ .., (Token::RParen, _)] if !inner.is_empty() => inner,
            _ => {
                let mut d = Diag::new(whole.clone(), "wrong form of `#[derive(...)]`");
                d.help("write the names in parentheses: `#[derive(Serialize, Deserialize)]`");
                self.errors.push(d);
                return out;
            }
        };
        for part in inner.split(|x| x.0 == Token::Comma) {
            let ok = part.len() % 2 == 1 && part.iter().enumerate().all(|(k, x)| if k % 2 == 0 { matches!(x.0, Token::Ident(_)) } else { x.0 == Token::ColonColon });
            if part.is_empty() {
                continue;
            }
            let span = part[0].1.start..part[part.len() - 1].1.end;
            if !ok {
                self.errors.push(Diag::new(span, "expected a name in `#[derive(...)]`"));
                continue;
            }
            let name: Vec<String> = part.iter().filter_map(|x| if let Token::Ident(n) = &x.0 { Some(n.clone()) } else { None }).collect();
            out.push((name.join("::"), span));
        }
        out
    }

    /// The generator that `name` in `#[derive(name)]` of file `i` means.
    fn find_generator(&mut self, i: usize, name: &str, call: &Span) -> Option<(usize, usize)> {
        // (for the warning about a `use` that nothing needs)
        let mut written = std::mem::take(&mut self.mods[i].written);
        let m = &self.mods[i];
        let found = match name.split_once("::") {
            Some((alias, rest)) => match m.aliases.get(alias) {
                Some((module, _)) => {
                    written.modules.insert(alias.to_string());
                    self.generator(&format!("{module}::{rest}"))
                }
                None => self.generator(name),
            },
            None => m
                .generators
                .iter()
                .position(|g| g.name == name)
                .map(|g| (i, g))
                .or_else(|| {
                    let full = m.generator_imports.get(name)?;
                    written.generators.insert(full.clone());
                    self.generator(full)
                })
                .or_else(|| {
                    let mut seen = HashSet::default();
                    m.globs.iter().find_map(|g| self.globbed_generator(g, name, &mut seen).inspect(|_| {
                        written.globs.insert(g.clone());
                    }))
                }),
        };
        self.mods[i].written = written;
        match found {
            Some((j, _)) if j == i => {
                let mut d = Diag::new(call.clone(), format!("the generator of `{name}` is in this file, so it cannot be used here"));
                d.help("a generator runs before the file that uses it is compiled: move it to a file of its own");
                self.errors.push(d);
                None
            }
            Some(f) => Some(f),
            None => {
                let short = name.rsplit("::").next().unwrap_or(name);
                let mut d = Diag::new(call.clone(), format!("cannot find a generator for `{name}`"));
                let known = self.mods.iter().find_map(|m| m.generators.iter().any(|g| g.name == short).then(|| self.files[m.file].module.clone()));
                d.help(match (known, short) {
                    (Some(m), _) => format!("add `use {m}::{short};`"),
                    (None, "Serialize" | "Deserialize") => format!("add `use std::serde::{short};`"),
                    _ => format!("a generator is a function with `#[deriveMacro({short})]`; bring it in with `use`"),
                });
                self.errors.push(d);
                None
            }
        }
    }

    /// Runs the jobs in one program and gives the code of each.
    fn run_generators(&mut self, jobs: &[Job]) -> Result<Vec<String>, Failed> {
        let mut src = String::from("use std::procMacro;\n");
        let mut targets: Vec<&(String, String)> = Vec::new();
        for j in jobs {
            if !targets.contains(&&j.target) {
                targets.push(&j.target);
                src.push_str(&format!("use {}::{} as flintGenerator{};\n", j.target.0, j.target.1, targets.len() - 1));
            }
        }
        src.push_str("void fn main() { }\n");
        // Which lines belong to which generator, for a wrong form of the function.
        let mut calls: Vec<Span> = Vec::new();
        for (k, j) in jobs.iter().enumerate() {
            let g = targets.iter().position(|t| **t == j.target).unwrap();
            let start = src.len();
            let tokens: Vec<String> = j.tokens.iter().map(|t| text_literal(t)).collect();
            let places: Vec<String> = j.places.iter().map(|p| p.to_string()).collect();
            src.push_str(&format!(
                "own Writer fn flintJob{k}() {{\n    input := own procMacro::decode([{}], [{}]);\n    code := own flintGenerator{g}(input);\n    return procMacro::encode(code);\n}}\n",
                tokens.join(", "),
                places.join(", ")
            ));
            calls.push(start..src.len());
        }

        // The generators are a program for this computer, whatever the flags of the program are.
        use std::sync::atomic::Ordering::Relaxed;
        let flags = [&NO_STD, &NO_MAIN, &NO_HEAP, &HEAP_SIZES];
        let saved: Vec<bool> = flags.iter().map(|f| f.swap(false, Relaxed)).collect();
        let triple = crate::cfg::TRIPLE.lock().ok().and_then(|mut t| t.take());
        let assumed = crate::cfg::ASSUMED.lock().ok().and_then(|mut t| t.take());
        let entry = self.root.join("derive.fl#");
        let mut active = self.active.clone();
        active.extend(targets.iter().map(|t| t.0.clone()));
        let (project, result, cycle) = load_with(&entry, "generators", src, &self.root, self.std_dir.clone(), self.read, false, active);
        let done: Result<(Vec<String>, Vec<Diag>), (Vec<Diag>, Option<usize>)> = match result {
            Err(d) => Err((d, None)),
            Ok(program) => std::thread::scope(|s| {
                // (A thread of its own: the checker keeps its tables of types per thread.)
                let run = move || {
                    let (program, mut info) = crate::checker::check(program).map_err(|d| (d, None))?;
                    crate::prove::run(&program, &mut info).map_err(|d| (d, None))?;
                    let program = crate::capture_parts::split(program, &mut info);
                    let names: Vec<String> = (0..jobs.len()).map(|k| format!("flintJob{k}")).collect();
                    let codes = crate::interp::run_generators(&program, &info, &names).map_err(|(k, d)| (vec![d], Some(k)))?;
                    Ok((codes, info.warnings))
                };
                let t = std::thread::Builder::new().stack_size(crate::INTERPRETER_STACK).spawn_scoped(s, run).expect("a thread for the generators");
                t.join().unwrap_or_else(|_| Err((vec![Diag::new(0..0, "internal error: the generators crashed")], None)))
            }),
        };
        for (f, v) in flags.iter().zip(saved) {
            f.store(v, Relaxed);
        }
        if let Ok(mut t) = crate::cfg::TRIPLE.lock() {
            *t = triple;
        }
        if let Ok(mut t) = crate::cfg::ASSUMED.lock() {
            *t = assumed;
        }
        let (diags, job) = match done {
            Ok((codes, warnings)) => {
                self.adopt_warnings(&project, &warnings);
                return Ok(codes);
            }
            Err(e) => e,
        };
        if cycle {
            return Err(Failed::Cycle);
        }
        if let Some(k) = job {
            // The generator itself panicked.
            let j = &jobs[k];
            let mut d = Diag::new(j.call.clone(), format!("the generator of `{}` failed: {}", j.derive, diags[0].msg));
            d.help(format!("it failed at {}", project.place(diags[0].span.start)));
            self.errors.push(d);
            return Err(Failed::Told);
        }
        for d in &diags {
            let d = project.resolve(d);
            if project.file_at(d.span.start) == 0 {
                // The call in the program above: the function has another form.
                let j = calls.iter().position(|c| c.contains(&d.span.start)).map(|k| &jobs[k]).unwrap_or(&jobs[0]);
                let mut e = Diag::new(j.call.clone(), format!("`{}` of `{}` cannot be used as a generator: {}", j.target.1, self.module_file(&j.target.0), d.msg));
                e.help(format!("its form is `pub own TokenStream fn {}(TokenStream input) {{ ... }}` with `TokenStream` of `std::procMacro`", j.target.1));
                self.errors.push(e);
                break;
            }
            let d = self.adopt(&project, &d);
            self.errors.push(d);
        }
        Err(Failed::Told)
    }

    /// The warnings about the project's files with generators, which are not part of the
    /// program itself (`finish` finds those of the others).
    fn adopt_warnings(&mut self, project: &Project, warnings: &[Diag]) {
        let live = self.live();
        for d in warnings {
            let d = project.resolve(d);
            let f = &project.files[project.file_at(d.span.start)];
            let here = self.files.iter().position(|h| h.path == f.path);
            if here.is_none_or(|i| live.contains(&i)) || f.module.starts_with("std::") {
                continue;
            }
            let d = self.adopt(project, &d);
            if !self.warnings.iter().any(|w| w.span == d.span && w.msg == d.msg) {
                self.warnings.push(d);
            }
        }
    }

    /// A message about a file of the program with the generators, with places in the files here.
    fn adopt(&mut self, project: &Project, d: &Diag) -> Diag {
        let mut fix = |s: &Span| {
            let f = &project.files[project.file_at(s.start)];
            let here = self.files.iter().chain(self.generated.iter().map(|g| &g.0)).find(|h| h.path == f.path).map(|h| h.base);
            let base = here.unwrap_or_else(|| {
                let base = self.next_base;
                self.next_base += f.src.len() + 1;
                self.generated.push((SourceFile { name: f.name.clone(), path: f.path.clone(), module: format!("{}#generator", f.module), src: f.src.clone(), base, origin: None }, None));
                base
            });
            s.start - f.base + base..s.end - f.base + base
        };
        let mut out = d.clone();
        out.span = fix(&d.span);
        out.notes = d.notes.iter().map(|(s, t)| (fix(s), t.clone())).collect();
        out
    }

    /// Adds the code of a generator to the file with the `derive`.
    fn add_generated(&mut self, job: &Job, code: &str) {
        let base = self.next_base;
        let mut src = String::new();
        let mut tokens = Vec::new();
        let mut joint = true;
        for t in code.split('\x01').filter(|t| !t.is_empty()) {
            // `i-120:126 Player`
            let (head, text) = t.split_once(' ').unwrap_or((t, ""));
            let (kind, place) = head.split_at(2.min(head.len()));
            let (start, end) = place.split_once(':').unwrap_or(("0", "0"));
            let origin = start.parse().unwrap_or(0)..end.parse().unwrap_or(0);
            if !joint {
                src.push(' ');
            }
            let at = base + src.len();
            src.push_str(text);
            if origin.end > 0 {
                tokens.push((at..base + src.len(), origin));
            }
            joint = kind.ends_with('+');
            if matches!(text, ";" | "{" | "}") {
                src.push('\n');
                joint = true;
            }
        }
        self.next_base += src.len() + 1;
        let host = self.files[self.mods[job.module].file].module.clone();
        let count = self.generated.len();
        let file = SourceFile {
            name: format!("derive({}) in {}", job.derive, self.files[self.mods[job.module].file].name),
            path: PathBuf::from(format!("derive{count}.fl#")),
            module: format!("{}{}#{count}", if host.is_empty() { "main" } else { &host }, format_args!("#{}", job.derive.replace("::", "."))),
            src: src.clone(),
            base,
            origin: Some(Origin { derive: job.derive.clone(), call: job.call.clone(), tokens }),
        };
        self.generated.push((file, Some(job.module)));
        match lexer::lex(&src) {
            Ok(t) => {
                let t = t.into_iter().map(|(t, s)| (t, s.start + base..s.end + base)).collect();
                self.add_tokens(job.module, t);
            }
            Err(diags) => {
                for mut d in diags {
                    shift_diag(&mut d, base);
                    self.errors.push(d);
                }
            }
        }
    }
}

impl Project {
    /// A message about generated code, moved to the code it was made from: to the tokens of
    /// the struct that the generator put there, otherwise to the name in `#[derive(...)]`.
    pub fn resolve(&self, d: &Diag) -> Diag {
        let mut out = d.clone();
        let Some(o) = self.origin_at(d.span.start) else {
            out.notes.retain(|(s, _)| self.origin_at(s.start).is_none());
            return out;
        };
        let (span, exact) = o.place(&d.span);
        out.span = span;
        out.notes = d.notes.iter().filter(|(s, _)| self.origin_at(s.start).is_none()).cloned().collect();
        let compile_error = {
            let f = &self.files[self.file_at(d.span.start)];
            f.src.get(d.span.start - f.base..).is_some_and(|s| s.starts_with("compileError"))
        };
        if !compile_error {
            if !exact {
                out.label = None;
            }
            out.msg = format!("{} (in the code of `#[derive({})]`)", d.msg, o.derive);
        }
        out
    }

    /// The generated file an offset is in.
    pub fn origin_at(&self, offset: usize) -> Option<&Origin> {
        self.files.get(self.file_at(offset))?.origin.as_ref()
    }
}

impl Origin {
    /// Where in the program a part of the generated code comes from, and whether all of it does.
    fn place(&self, s: &Span) -> (Span, bool) {
        let inside: Vec<&(Span, Span)> = self.tokens.iter().filter(|(g, _)| g.start < s.end && g.end > s.start).collect();
        match (inside.first(), inside.last()) {
            (Some(a), Some(b)) => {
                let whole = a.0.start <= s.start && b.0.end >= s.end && a.1.start < b.1.end;
                (if whole { a.1.start..b.1.end } else { a.1.clone() }, whole)
            }
            _ => (self.call.clone(), false),
        }
    }

    /// The place of one offset.
    pub fn offset(&self, at: usize) -> usize {
        self.place(&(at..at + 1)).0.start
    }
}

/// Whether the last `)` closes `(Type as Trait)`.
fn ends_with_as(t: &[(Token, Span)]) -> bool {
    let mut depth = 0i32;
    for (tok, _) in t.iter().rev() {
        match tok {
            Token::RParen => depth += 1,
            Token::LParen => depth -= 1,
            Token::As if depth == 1 => return true,
            Token::Semi | Token::LBrace | Token::RBrace => return false,
            _ => {}
        }
        if depth == 0 {
            return false;
        }
    }
    false
}
