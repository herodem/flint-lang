//! `flint complete`: the names that can be written at the cursor, for editors.
//!
//! The file is read by the loader, the parser and the checker of the compiler, with the
//! name `repair::MARK` at the cursor and with mistakes left out (see repair.rs). What
//! stands before the cursor says what is asked for (`Context`). The checker then notes the
//! type before the `.` or the variables it knows at the mark (`complete_check.rs`); the
//! rest is read from the declarations of the program.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::lexer::Token;
use crate::modules::auto_use::{Edit, Found};
use crate::modules::Project;
use crate::repair::{self, Tokens, MARK};
use crate::report::{json_range, json_str};
use crate::tables::HashSet;

/// What is written at the cursor.
#[derive(Clone, Debug, PartialEq)]
pub enum Context {
    /// A comment, a text, a new name: nothing is offered.
    Nothing,
    /// `value.`
    Member,
    /// `List::`, `math::`, `::std::math::` (`root`).
    Path { segs: Vec<String>, root: bool },
    /// `Point { `, `Shape::Rect { w = 1.0, `: the fields not written yet, when this is a
    /// value of a struct (the `{` may also start the body of a function).
    Fields { path: Vec<String>, given: Vec<String> },
    /// The start of an arm of a `match`.
    Arm,
    /// `use std::`, `use std::heap::{List, `
    Use { path: Vec<String>, list: bool },
    Name,
}

/// One name to offer.
#[derive(Clone, Default)]
pub struct Item {
    pub name: String,
    pub kind: &'static str,
    pub detail: String,
    pub doc: String,
    /// Where it is declared (for its `//` comments).
    pub decl: Option<Span>,
    /// What is written instead of the name, as a snippet.
    pub insert: Option<String>,
    /// Smaller numbers come first.
    pub group: u8,
    /// What a new `use` brings, and the change of the file that writes it.
    pub new_use: Option<(String, Edit)>,
}

/// A method found by the checker: whose it is, and its types.
pub struct Method {
    /// The type of its `impl` or its trait, and its name there.
    pub owner: String,
    pub name: String,
    pub receiver: &'static str,
    pub params: Vec<String>,
    pub ret: String,
    pub group: u8,
}

pub struct State {
    file: PathBuf,
    line: usize,
    col: usize,
    pub context: Option<Context>,
    /// The declaration with the cursor: only its body is checked.
    pub around: Option<Span>,
    /// The module of the file.
    pub module: String,
    /// The names of the file (its own, from `use` and the prelude) with their full names.
    pub names: Vec<(String, String)>,
    /// The names of modules there.
    pub modules: Vec<(String, String)>,
    /// What the module before the `::` has.
    pub of_module: Option<Vec<(String, String)>>,
    /// The kind of every declaration, by its full name.
    pub kinds: Vec<(String, &'static str)>,
    /// Constants of types and traits: the owner, the name, its place, whether it can be used here.
    pub consts: Vec<(String, Spanned<String>, bool)>,
    /// Found by the checker.
    pub fields: Vec<(String, String, Option<(String, String)>)>,
    pub methods: Vec<Method>,
    pub vars: Vec<(String, String, bool)>,
    pub arms: Vec<Item>,
    /// Names that need a `use` first.
    pub unused: Option<Found>,
    /// The `use` that the name before the `::` needs.
    pub needs_use: Option<(String, Edit)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// From here on the program is read for the cursor at a line and a UTF-16 column of `file`.
pub fn start(file: &Path, line: usize, col: usize) {
    let state = State {
        file: file.to_path_buf(),
        line,
        col,
        context: None,
        around: None,
        module: String::new(),
        names: Vec::new(),
        modules: Vec::new(),
        of_module: None,
        kinds: Vec::new(),
        consts: Vec::new(),
        fields: Vec::new(),
        methods: Vec::new(),
        vars: Vec::new(),
        arms: Vec::new(),
        unused: None,
        needs_use: None,
    };
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

pub fn active() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Whether the body of the function named at `at` need not be checked.
pub fn skips(at: &Span) -> bool {
    with(|s| s.around.as_ref().is_none_or(|r| !r.contains(&at.start))).unwrap_or(false)
}

/// The place of the cursor when `path` is its file.
pub fn cursor(path: &Path) -> Option<(usize, usize)> {
    with(|s| {
        let same = path == s.file || path.file_name() == s.file.file_name() && std::fs::canonicalize(path).ok().is_some_and(|p| Some(p) == std::fs::canonicalize(&s.file).ok());
        same.then_some((s.line, s.col))
    })?
}

/// The byte offset in `src` of a line and a UTF-16 column.
pub fn offset(src: &str, line: usize, col: usize) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match src[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return src.len(),
        }
    }
    let mut units = 0;
    let mut at = start;
    for c in src[start..].chars() {
        if units >= col || c == '\n' {
            break;
        }
        units += c.len_utf16();
        at += c.len_utf8();
    }
    at
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// ----- before the parser -------------------------------------------------------

/// Puts `MARK` in the place of the word at `at` and tells what it is (offsets in `src`).
pub fn place_mark(t: &mut Tokens, src: &str, at: usize) -> Context {
    // A text or a comment.
    if t.iter().any(|(tok, s)| matches!(tok, Token::Str(_) | Token::Char(_) | Token::Byte(_)) && s.start < at && (at < s.end || !src[s.clone()].ends_with(['"', '\'']) || s.len() == 1)) {
        return Context::Nothing;
    }
    let gap = &src[t.iter().rfind(|(_, s)| s.end <= at).map_or(0, |(_, s)| s.end)..at];
    let line = &gap[gap.rfind('\n').map_or(0, |i| i + 1)..];
    if line.contains("//") || gap.rfind("/*").is_some_and(|i| !gap[i..].contains("*/")) {
        return Context::Nothing;
    }
    let from = at - src[..at].chars().rev().take_while(|c| is_word(*c)).count();
    let to = at + src[at..].chars().take_while(|c| is_word(*c)).count();
    if src[from..to].starts_with(|c: char| c.is_ascii_digit()) || src[..from].ends_with('\'') {
        return Context::Nothing;
    }
    // `point.` right before `.x` is not a range.
    if let Some(i) = t.iter().position(|(tok, s)| *tok == Token::DotDot && s.start + 1 == at) {
        let s = t[i].1.clone();
        t.splice(i..=i, [(Token::Dot, s.start..at), (Token::Dot, at..s.end)]);
    }
    let m = t.iter().position(|(_, s)| s.start >= from).unwrap_or(t.len());
    let old = t[m..].iter().take_while(|(_, s)| s.start < to).count();
    t.splice(m..m + old, [(Token::Ident(MARK.to_string()), from..to)]);

    let before = |n: usize| m.checked_sub(n).map(|i| &t[i].0);
    let stack = repair::open_at(t, m);
    let inner = stack.last().copied();
    if inner.is_some_and(|i| t[i].0 == Token::LBracket && i > 0 && t[i - 1].0 == Token::Hash) || stack.iter().any(|&i| i > 1 && t[i].0 == Token::LBracket && t[i - 1].0 == Token::Hash) {
        return Context::Nothing;
    }
    // `use a::b::{c, `
    if let Some(u) = (0..m).rev().take_while(|&i| matches!(t[i].0, Token::Use | Token::Ident(_) | Token::ColonColon | Token::LBrace | Token::Comma | Token::As | Token::Copy)).find(|&i| t[i].0 == Token::Use) {
        let list = t[u..m].iter().position(|x| x.0 == Token::LBrace).map(|i| u + i);
        let names = |r: &[(Token, Span)]| r.iter().filter_map(|x| if let Token::Ident(n) = &x.0 { Some(n.clone()) } else { None }).collect::<Vec<_>>();
        let path = names(&t[u + 1..list.unwrap_or(m)]);
        if !matches!(before(1), Some(Token::Use | Token::ColonColon | Token::LBrace | Token::Comma)) {
            return Context::Nothing;
        }
        // The end of the declaration, when it is not written yet.
        let mut end = m + 1;
        let here = to..to;
        if list.is_some() {
            while matches!(t.get(end), Some((Token::Comma | Token::Ident(_) | Token::As | Token::Copy, _))) && !src[to..t[end].1.start].contains('\n') {
                end += 1;
            }
            if !matches!(t.get(end), Some((Token::RBrace, _))) {
                t.insert(end, (Token::RBrace, here.clone()));
            }
            end += 1;
        }
        if !matches!(t.get(end), Some((Token::Semi, _))) {
            t.insert(end, (Token::Semi, here));
        }
        return Context::Use { path, list: list.is_some() };
    }
    match before(1) {
        Some(Token::Dot) => {
            // `1.` is the start of a number.
            let number = matches!(before(2), Some(Token::Int(_))) && before(3) != Some(&Token::Dot) && t[m - 2].1.end == t[m - 1].1.start;
            return if number { Context::Nothing } else { Context::Member };
        }
        Some(Token::ColonColon) => return path_before(t, m),
        Some(Token::Fn | Token::Struct | Token::Enum | Token::Trait | Token::Type | Token::As) => return Context::Nothing,
        // `i32 count`: a new name.
        Some(Token::Ident(n)) if !matches!(n.as_str(), "req" | "ens") && !src[t[m - 1].1.end..from].contains('\n') => return Context::Nothing,
        _ => {}
    }
    let Some(open) = inner.filter(|&i| t[i].0 == Token::LBrace) else { return Context::Name };
    match repair::brace(t, open) {
        repair::Brace::Match if matches!(before(1), Some(Token::LBrace | Token::RBrace | Token::Comma | Token::Semi | Token::Pipe)) => {
            // (after `A => value,` too; a block of an arm has its own `{`)
            if !matches!(t.get(m + 1).map(|x| &x.0), Some(Token::FatArrow | Token::LParen | Token::LBrace | Token::Pipe | Token::ColonColon)) {
                let end = to..to;
                t.splice(m + 1..m + 1, [Token::FatArrow, Token::LBrace, Token::RBrace].map(|x| (x, end.clone())));
            }
            Context::Arm
        }
        repair::Brace::Value if matches!(before(1), Some(Token::LBrace | Token::Comma)) => {
            // `struct Point {`, `impl Shape for Point {`
            let mut path = Vec::new();
            let mut k = open;
            if t[k - 1].0 == Token::Gt {
                k = (0..k).rev().find(|&i| t[i].0 == Token::Lt).unwrap_or(1);
            }
            while let Some((Token::Ident(n), _)) = k.checked_sub(1).map(|i| &t[i]) {
                path.insert(0, n.clone());
                k -= 1;
                if k == 0 || t[k - 1].0 != Token::ColonColon {
                    break;
                }
                k -= 1;
            }
            if matches!(k.checked_sub(1).map(|i| &t[i].0), Some(Token::Struct | Token::Enum | Token::Trait | Token::Impl | Token::For)) {
                return Context::Name;
            }
            let given = (open + 1..t.len().saturating_sub(1))
                .take_while(|&i| repair::open_at(t, i).contains(&open))
                .filter(|&i| t[i + 1].0 == Token::Eq && repair::open_at(t, i).last() == Some(&open))
                .filter_map(|i| if let Token::Ident(n) = &t[i].0 { Some(n.clone()) } else { None })
                .collect();
            Context::Fields { path, given }
        }
        _ => Context::Name,
    }
}

/// `a::b::` before the mark: the path becomes a part of the mark.
fn path_before(t: &mut Tokens, m: usize) -> Context {
    let mut segs = Vec::new();
    let mut k = m;
    let mut root = false;
    while k > 0 && t[k - 1].0 == Token::ColonColon {
        let mut j = k - 1;
        if j > 0 && t[j - 1].0 == Token::Gt {
            let mut depth = 0;
            let open = (0..j).rev().find(|&i| {
                depth += (t[i].0 == Token::Gt) as i32 - (t[i].0 == Token::Lt) as i32;
                depth == 0
            });
            j = open.unwrap_or(0);
        }
        match j.checked_sub(1).map(|i| &t[i].0) {
            Some(Token::Ident(n)) => {
                segs.insert(0, n.clone());
                k = j - 1;
            }
            Some(Token::RParen | Token::RBracket) => return Context::Nothing,
            _ => {
                root = true;
                k -= 1;
                break;
            }
        }
    }
    let span = t[k].1.start..t[m].1.end;
    t.splice(k..=m, [(Token::Ident(MARK.to_string()), span)]);
    if segs.is_empty() && !root {
        return Context::Nothing;
    }
    Context::Path { segs, root }
}

// ----- the answer --------------------------------------------------------------

/// Built-in types that can be written everywhere.
const TYPES: [&str; 19] = ["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool", "char", "string", "void", "Result"];

const KEYWORDS: [&str; 38] = [
    "if", "else", "while", "for", "do", "break", "continue", "return", "mut", "true", "false", "type", "fn", "struct", "enum", "copy", "impl", "this", "own", "match", "try", "foreach", "in",
    "const", "static", "unsafe", "using", "extern", "asm", "includeStr", "includeBytes", "trait", "where", "use", "pub", "as", "move", "union",
];

struct Answer<'a> {
    s: State,
    project: &'a Project,
    p: &'a Program,
    items: Vec<Item>,
}

/// The JSON list for `flint complete`.
pub fn answer(project: &Project, program: &Program) -> String {
    let context = with(|s| s.context.clone()).flatten().unwrap_or(Context::Nothing);
    if matches!(context, Context::Member | Context::Name | Context::Arm | Context::Fields { .. }) {
        // A mistake the checker is not ready for must not take the other names away.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::checker::look(program)));
        std::panic::set_hook(hook);
    }
    let Some(s) = STATE.with(|s| s.borrow_mut().take()) else { return "[]".to_string() };
    let mut a = Answer { s, project, p: program, items: Vec::new() };
    match context {
        Context::Nothing => {}
        Context::Member => a.members(),
        Context::Path { segs, root } => {
            a.path(&segs, root);
            if let Some(u) = a.s.needs_use.take() {
                a.items.iter_mut().for_each(|i| i.new_use = Some(u.clone()));
            }
        }
        Context::Fields { path, given } => {
            if !a.fields(&path, &given) {
                a.all_names();
            }
        }
        Context::Arm => {
            a.items = std::mem::take(&mut a.s.arms);
            if a.items.is_empty() {
                a.all_names();
            }
        }
        Context::Use { path, list } => a.uses(&path, list),
        Context::Name => a.all_names(),
    }
    a.json()
}

/// Types without the paths of their modules (`std::heap::List<i32>` → `List<i32>`).
fn short(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let n = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').map(char::len_utf8).sum::<usize>();
        if n > 0 && rest[n..].starts_with("::") {
            rest = &rest[n + 2..];
            continue;
        }
        let n = n.max(c.len_utf8());
        out.push_str(&rest[..n]);
        rest = &rest[n..];
    }
    crate::same_names::plain(&out).replace('\u{2B9}', "")
}

fn base(name: &str) -> &str {
    if name.starts_with('(') {
        return name;
    }
    name.split('<').next().unwrap_or(name).trim()
}

fn call_snippet(name: &str, params: usize) -> Option<String> {
    Some(if params == 0 { format!("{name}()") } else { format!("{name}($0)") })
}

fn variant_snippet(v: &VariantDecl) -> Option<String> {
    match &v.data {
        VariantData::None => None,
        VariantData::Tuple(_) => Some(format!("{}($0)", v.name.0)),
        VariantData::Named(fs) => {
            let fs: Vec<String> = fs.iter().enumerate().map(|(i, f)| format!("{} = ${}", f.name.0, i + 1)).collect();
            Some(format!("{} {{ {} }}", v.name.0, fs.join(", ")))
        }
    }
}

impl Answer<'_> {
    fn add(&mut self, name: &str, kind: &'static str, detail: String, group: u8) -> &mut Item {
        self.items.push(Item { name: name.to_string(), kind, detail, group, ..Item::default() });
        self.items.last_mut().unwrap()
    }

    /// `x.`
    fn members(&mut self) {
        for (name, ty, of) in std::mem::take(&mut self.s.fields) {
            let decl = of.and_then(|(s, f)| self.p.structs.iter().find(|x| x.name.0 == s)?.fields.iter().find(|x| x.name.0 == f).map(|x| x.name.1.clone()));
            let detail = format!("{} {name}", short(&ty));
            self.add(&name, "field", detail, 0).decl = decl;
        }
        for m in std::mem::take(&mut self.s.methods) {
            let shown = crate::same_names::plain(base_method_name(&m.name));
            let func = self
                .p
                .impls
                .iter()
                .filter(|i| base(&i.target.0) == base(&m.owner))
                .flat_map(|i| &i.methods)
                .chain(self.p.traits.iter().filter(|t| t.name.0 == m.owner).flat_map(|t| &t.methods))
                .find(|x| x.func.name.0 == m.name)
                .map(|x| &x.func);
            let mut parts: Vec<String> = Some(m.receiver.to_string()).into_iter().filter(|r| !r.is_empty()).collect();
            for (i, p) in m.params.iter().enumerate() {
                let name = func.and_then(|f| f.params.get(i)).map_or("", |p| p.name.0.as_str());
                parts.push(format!("{} {name}", short(p)).trim_end().to_string());
            }
            let detail = format!("{} fn {shown}({})", short(&m.ret), parts.join(", "));
            let decl = func.map(|f| f.name.1.clone());
            let item = self.add(&shown, "method", detail, m.group);
            item.decl = decl;
            item.insert = call_snippet(&shown, m.params.len());
        }
    }

    /// A declaration by its full name.
    fn declared(&mut self, name: &str, full: &str, group: u8) {
        let p = self.p;
        let kind = self.s.kinds.iter().find(|k| k.0 == full).map(|k| k.1);
        let at = |n: &Spanned<String>| Some(n.1.clone()).filter(|_| n.0 == full);
        let func = p.funcs.iter().find(|f| f.name.0 == full);
        let decl = match func {
            Some(f) => Some(f.name.1.clone()),
            None => p.structs.iter().find_map(|x| at(&x.name)).or_else(|| p.enums.iter().find_map(|x| at(&x.name))).or_else(|| p.traits.iter().find_map(|x| at(&x.name))).or_else(|| p.aliases.iter().find_map(|x| at(&x.name))).or_else(|| p.globals.iter().find_map(|x| at(&x.name))),
        };
        let Some(kind) = kind.or(func.map(|_| "function")) else { return };
        let item = self.add(name, kind, String::new(), group);
        item.decl = decl;
        if let Some(f) = func {
            item.insert = call_snippet(name, f.params.len());
        }
    }

    /// The full name of a type written `path`.
    fn resolve(&self, path: &[String], root: bool) -> Option<String> {
        if root {
            return Some(path.join("::"));
        }
        let (last, first) = path.split_last()?;
        if first.is_empty() {
            if last == "Self" {
                return self.impl_here().map(|i| base(&i.target.0).to_string());
            }
            let known = self.s.names.iter().find(|n| n.0 == *last).map(|n| n.1.clone());
            return known.or_else(|| (crate::types::Type::from_name(last).is_some() || last == "Option").then(|| last.clone()));
        }
        let module = &self.s.modules.iter().find(|m| m.0 == first[0])?.1;
        Some(format!("{module}::{}", path[1..].join("::")))
    }

    fn impl_here(&self) -> Option<&ImplBlock> {
        let r = self.s.around.as_ref()?;
        self.p.impls.iter().find(|i| r.contains(&i.target.1.start))
    }

    /// Whether a private part of the type or module may be used in the file.
    fn mine(&self, owner: &str) -> bool {
        self.p.vis.item_module.get(owner).is_none_or(|m| *m == self.s.module)
    }

    fn static_method(&mut self, m: &crate::ast::Method, group: u8) {
        let name = crate::same_names::plain(base_method_name(&m.func.name.0));
        if m.receiver.is_some() || crate::assoc_consts::is_const_name(&m.func.name.0) || self.items.iter().any(|i| i.name == name) {
            return;
        }
        let item = self.add(&name, "function", String::new(), group);
        item.decl = Some(m.func.name.1.clone());
        item.insert = call_snippet(&name, m.func.params.len());
    }

    fn constants(&mut self, owner: &str) {
        for (of, name, usable) in self.s.consts.clone() {
            if of == owner && usable && !self.items.iter().any(|i| i.name == name.0) {
                self.add(&name.0, "constant", String::new(), 1).decl = Some(name.1);
            }
        }
    }

    /// `Type::`, `module::`
    fn path(&mut self, segs: &[String], root: bool) {
        if let Some(names) = self.s.of_module.take() {
            for (name, full) in names {
                self.declared(&name, &full, 1);
            }
        }
        if root {
            self.submodules(segs);
        }
        if !self.items.is_empty() {
            return;
        }
        let p = self.p;
        // `T::` with `where T : Shape`
        if let ([t], Some(r), false) = (segs, self.s.around.clone(), root) {
            let of_impls = p.impls.iter().filter(|i| r.contains(&i.target.1.start)).flat_map(|i| i.wheres.iter().chain(i.methods.iter().flat_map(|m| &m.func.wheres)));
            let of_funcs = p.funcs.iter().filter(|f| r.contains(&f.name.1.start)).flat_map(|f| &f.wheres);
            let mut traits: Vec<String> = of_impls.chain(of_funcs).filter(|w| short(&w.param.0) == *t).flat_map(|w| w.traits.iter().map(|t| t.0.clone())).collect();
            if t == "Self" {
                traits.extend(p.traits.iter().filter(|t| r.contains(&t.name.1.start)).map(|t| t.name.0.clone()));
            }
            for d in p.traits.iter().filter(|d| traits.contains(&d.name.0)) {
                for a in &d.assoc {
                    self.add(&a.0, "type", format!("type {}", a.0), 1).decl = Some(a.1.clone());
                }
            }
            self.of_traits(traits);
            if !self.items.is_empty() {
                return;
            }
        }
        let Some(mut full) = self.resolve(segs, root) else { return };
        for _ in 0..8 {
            match p.aliases.iter().find(|a| a.name.0 == full).map(|a| &a.target.0) {
                Some(TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. }) => full = name.clone(),
                _ => break,
            }
        }
        if let Some(e) = p.enums.iter().find(|e| e.name.0 == full) {
            for v in &e.variants {
                let item = self.add(&v.name.0, "variant", String::new(), 0);
                item.decl = Some(v.name.1.clone()).filter(|s| !s.is_empty());
                item.insert = variant_snippet(v);
            }
        }
        self.constants(&full);
        let mut traits = Vec::new();
        for i in p.impls.iter().filter(|i| base(&i.target.0) == full) {
            for m in &i.methods {
                if i.trait_name.is_some() || m.pub_span.is_some() || self.mine(&full) {
                    self.static_method(m, if i.trait_name.is_some() { 2 } else { 1 });
                }
            }
            traits.extend(i.trait_name.iter().map(|t| t.0.clone()));
        }
        self.of_traits(traits);
        let number = crate::types::Type::from_name(&full).is_some_and(|t| t.is_numeric() || t == crate::types::Type::Bool);
        if number {
            self.add("parse", "function", format!("Result<{full}, string> fn parse(string text)"), 1).insert = call_snippet("parse", 1);
        } else if full == "string" {
            self.add("format", "function", "own String fn format(string text, args...)".into(), 1).insert = call_snippet("format", 1);
        } else if p.enums.iter().any(|e| e.name.0 == full && e.generics.is_empty() && e.variants.iter().all(|v| matches!(v.data, VariantData::None))) {
            let name = short(&full);
            for (n, sig, params) in [("from", format!("Result<{name}, string> fn from(number)"), 1), ("count", "usize fn count()".to_string(), 0), ("fromIndex", format!("{name} fn fromIndex(usize i)"), 1)] {
                if !self.items.iter().any(|i| i.name == n) {
                    self.add(n, "function", sig, 3).insert = call_snippet(n, params);
                }
            }
        }
    }

    /// The functions without `this` and the constants that traits give.
    fn of_traits(&mut self, traits: Vec<String>) {
        let p = self.p;
        let mut todo = traits;
        let mut seen = HashSet::default();
        while let Some(t) = todo.pop() {
            if !seen.insert(t.clone()) {
                continue;
            }
            self.constants(&t);
            if let Some(d) = p.traits.iter().find(|d| d.name.0 == t) {
                d.methods.iter().for_each(|m| self.static_method(m, 2));
                todo.extend(d.supers.iter().map(|s| s.0.clone()));
            }
        }
    }

    /// `Point { `: whether it is a value with named fields.
    fn fields(&mut self, path: &[String], given: &[String]) -> bool {
        let p = self.p;
        let mut found: Vec<(Spanned<String>, bool)> = Vec::new();
        if let Some(s) = self.resolve(path, false).and_then(|full| p.structs.iter().find(|s| s.name.0 == full)) {
            let mine = self.mine(&s.name.0);
            found.extend(s.fields.iter().map(|f| (f.name.clone(), mine || f.is_pub)));
        } else if let Some((v, e)) = path.split_last().filter(|x| !x.1.is_empty()) {
            let e = self.resolve(e, false).and_then(|full| p.enums.iter().find(|e| e.name.0 == full));
            if let Some(VariantData::Named(fs)) = e.and_then(|e| e.variants.iter().find(|x| x.name.0 == *v)).map(|v| &v.data) {
                found.extend(fs.iter().map(|f| (f.name.clone(), true)));
            } else {
                return false;
            }
        } else {
            return false;
        }
        for (f, usable) in found {
            if usable && !given.contains(&f.0) {
                let item = self.add(&f.0, "field", String::new(), 0);
                item.decl = Some(f.1);
                item.insert = Some(format!("{} = $0", f.0));
            }
        }
        true
    }

    fn all_names(&mut self) {
        for (name, ty, param) in std::mem::take(&mut self.s.vars) {
            self.add(&name, if param { "parameter" } else { "variable" }, format!("{} {name}", short(&ty)), 0);
        }
        if let Some(r) = self.s.around.clone() {
            let p = self.p;
            let generics = p.impls.iter().filter(|i| r.contains(&i.target.1.start)).flat_map(|i| i.generics.iter().chain(i.methods.iter().filter(|m| self.has_cursor(&m.func)).flat_map(|m| &m.func.generics)));
            let of_funcs = p.funcs.iter().filter(|f| r.contains(&f.name.1.start)).flat_map(|f| &f.generics);
            let names: Vec<String> = generics.chain(of_funcs).map(|g| short(&g.name.0)).collect();
            for n in names {
                self.add(&n, "type", "type parameter".into(), 1);
            }
            // Functions written inside this one.
            for f in p.funcs.iter().filter(|f| r.contains(&f.name.1.start) && f.name.0.contains(crate::same_names::SAME_MARK)) {
                let name = crate::same_names::short(&f.name.0);
                let item = self.add(&name, "function", String::new(), 0);
                item.decl = Some(f.name.1.clone());
                item.insert = call_snippet(&name, f.params.len());
            }
        }
        for (name, full) in std::mem::take(&mut self.s.names) {
            let group = if self.p.vis.item_module.get(&full).is_some_and(|m| *m == self.s.module) { 1 } else { 2 };
            self.declared(&name, &full, group);
        }
        for (name, module) in std::mem::take(&mut self.s.modules) {
            self.add(&name, "module", format!("module {module}"), 1);
        }
        for t in TYPES {
            self.add(t, "type", "built-in type".into(), 3);
        }
        self.add("Option", "enum", "enum Option<T>".into(), 3);
        for (n, sig, snippet) in [("Some", "Option::Some(T)", "Some($0)"), ("None", "Option::None", "None"), ("Ok", "Result: Ok(T)", "Ok($0)"), ("Err", "Result: Err(E)", "Err($0)"), ("panic", "panic(string text)", "panic($0)")] {
            if !self.items.iter().any(|i| i.name == n) {
                self.add(n, if n == "panic" { "function" } else { "variant" }, sig.into(), 3).insert = Some(snippet.to_string());
            }
        }
        for k in KEYWORDS {
            self.add(k, "keyword", String::new(), 4);
        }
        self.unused();
    }

    /// The names that need a `use`; those the file has already mean something else here.
    fn unused(&mut self) {
        let Some(found) = self.s.unused.take() else { return };
        let have: HashSet<String> = self.items.iter().map(|i| i.name.clone()).collect();
        let files = Project { files: found.files, links: Vec::new(), names: Vec::new(), regions: Vec::new() };
        for u in found.names.into_iter().filter(|u| !have.contains(&u.name)) {
            let (detail, doc) = match &u.decl {
                Some(at) => crate::defs::declaration(&files, at),
                None => (format!("module {}", u.path), String::new()),
            };
            let insert = if u.kind == "function" { call_snippet(&u.name, !u.no_params as usize) } else { None };
            self.items.push(Item { name: u.name, kind: u.kind, detail, doc, insert, group: 5, new_use: Some((u.path, u.edit)), ..Item::default() });
        }
    }

    /// Whether the cursor is after the name of `f` and before the next method.
    fn has_cursor(&self, f: &Func) -> bool {
        let at = self.cursor_at();
        let next = self.p.impls.iter().flat_map(|i| &i.methods).map(|m| m.func.name.1.start).filter(|&s| s > f.name.1.start).min();
        f.name.1.start <= at && next.is_none_or(|n| at < n)
    }

    fn cursor_at(&self) -> usize {
        self.project.files.iter().find(|f| cursor_file(&self.s.file, &f.path)).map_or(0, |f| f.base + offset(&f.src, self.s.line, self.s.col))
    }

    /// `use `, `use std::`, `use std::heap::{`
    fn uses(&mut self, path: &[String], list: bool) {
        for (name, full) in self.s.of_module.take().unwrap_or_default() {
            self.declared(&name, &full, 0);
            if let Some(i) = self.items.last_mut() {
                i.insert = None;
            }
        }
        if !list {
            self.submodules(path);
        }
    }

    fn submodules(&mut self, path: &[String]) {
        for (name, detail) in std::mem::take(&mut self.s.modules) {
            let shown = if path.is_empty() { name.clone() } else { format!("{}::{name}", path.join("::")) };
            if !self.items.iter().any(|i| i.name == name && i.kind == "module") {
                self.add(&name, "module", if detail.is_empty() { format!("module {shown}") } else { detail }, 1);
            }
        }
    }

    fn json(mut self) -> String {
        let plain = |n: &str| !n.is_empty() && n.chars().all(is_word) || n.chars().all(|c| c.is_ascii_digit());
        self.items.retain(|i| plain(&i.name));
        self.items.sort_by(|a, b| (a.group, &a.name, a.new_use.as_ref().map(|u| &u.0)).cmp(&(b.group, &b.name, b.new_use.as_ref().map(|u| &u.0))));
        let mut seen = HashSet::default();
        self.items.retain(|i| seen.insert((i.name.clone(), i.new_use.as_ref().map(|u| u.0.clone()))));
        let src = self.project.files.iter().find(|f| cursor_file(&self.s.file, &f.path)).map(|f| f.src.clone());
        let items: Vec<String> = self
            .items
            .iter()
            .map(|i| {
                let (decl, doc) = match &i.decl {
                    Some(d) if !d.is_empty() => crate::defs::declaration(self.project, d),
                    _ => (String::new(), i.doc.clone()),
                };
                let detail = crate::report::tidy_text(if i.detail.is_empty() { &decl } else { &i.detail });
                let mut out = format!("{{\"name\":{},\"kind\":\"{}\",\"group\":{}", json_str(&i.name), i.kind, i.group);
                for (key, text) in [("detail", detail.as_str()), ("doc", doc.as_str()), ("insert", i.insert.as_deref().unwrap_or(""))] {
                    if !text.is_empty() {
                        out.push_str(&format!(",\"{key}\":{}", json_str(text)));
                    }
                }
                if let (Some((path, e)), Some(src)) = (&i.new_use, &src) {
                    out.push_str(&format!(",\"use\":{{\"path\":{},\"range\":{},\"text\":{}}}", json_str(path), json_range(src, &e.at), json_str(&e.text)));
                }
                out.push('}');
                out
            })
            .collect();
        format!("[{}]", items.join(","))
    }
}

fn cursor_file(a: &Path, b: &Path) -> bool {
    a == b || a.file_name() == b.file_name() && std::fs::canonicalize(a).ok().is_some_and(|a| std::fs::canonicalize(b).ok() == Some(a))
}
