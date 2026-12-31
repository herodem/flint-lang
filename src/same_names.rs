//! Methods of the same name from several traits, like in Rust:
//!
//! ```text
//! impl Pilot  for Human { void fn fly(this) { ... } }
//! impl Wizard for Human { void fn fly(this) { ... } }
//! (h as Pilot).fly();      // `h.fly()` alone is not clear
//! ```
//!
//! The rest of the compiler finds a method by its type and its name. Where some
//! type has two methods of one name, `apply` gives them in the merged program
//! names of their own (`flyʺPilot`): in the trait, in its impls and, once the
//! checker knows which one is meant, in the calls (`OpUse::Rename`). Messages
//! show the name as written (`plain`).
//!
//! The traits of `std::core` keep their names, because the language itself calls
//! their methods (`foreach`, operators); the other method gets the new name.

use crate::ast::{base_method_name, Expr, Program};
use std::collections::BTreeSet;
use crate::tables::{HashMap, HashSet};

/// Stands before the name of the trait in the new name of a method.
pub const SAME_MARK: char = '\u{2BA}';

/// The new names of a method, by the name as written: with the trait of each.
pub type SameNames = HashMap<String, Vec<(String, String)>>;

/// The trait without the mark of its declaration with parameters (see trait_defaults.rs).
fn plain_trait(tr: &str) -> &str {
    tr.trim_end_matches(crate::types::TRAIT_MARK)
}

fn new_name(method: &str, tr: &str) -> String {
    format!("{method}{SAME_MARK}{}", plain_trait(tr).replace("::", &SAME_MARK.to_string()))
}

/// The text of a message with the names of methods as they are written.
pub fn plain(text: &str) -> String {
    if !text.contains(SAME_MARK) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut hidden = false;
    for c in text.chars() {
        hidden = c == SAME_MARK || hidden && (c.is_alphanumeric() || c == '_');
        if !hidden {
            out.push(c);
        }
    }
    out
}

/// The name of a function without its module, as it is written: `onTick` of `app::onTick`,
/// also when it is written inside another function (`modules::Renamer::inner_fn`).
pub fn short(name: &str) -> String {
    plain(name.rsplit("::").next().unwrap_or(name))
}

struct Chosen<'a>(&'a SameNames, HashMap<(usize, usize), String>);

impl crate::assoc_consts::Rewrite for Chosen<'_> {
    fn expr(&mut self, e: &mut crate::ast::Spanned<Expr>) {
        let (name, tr) = match &mut e.0 {
            Expr::MethodCall { method, of: Some(of), .. } => (method, of.name.0.clone()),
            Expr::MethodCall { method: name, path: true, .. } | Expr::Path { name, .. } | Expr::Variant { variant: name, .. } => match self.1.get(&(name.1.start, name.1.end)) {
                Some(tr) => (name, tr.clone()),
                None => return,
            },
            _ => return,
        };
        let base = base_method_name(&name.0);
        if let Some((n, _)) = self.0.get(base).and_then(|l| l.iter().find(|(_, t)| *t == plain_trait(&tr))) {
            name.0 = format!("{n}{}", &name.0[base.len()..]);
        }
    }
}

/// Gives the methods that would meet in one type names of their own.
pub fn apply(p: &mut Program) -> SameNames {
    // For each type (roughly: all slices, all tuples together) the traits with a method of the name.
    let mut have: HashMap<(String, String), BTreeSet<Option<String>>> = HashMap::default();
    let supplied: HashMap<&str, Vec<&str>> = p.traits.iter().map(|t| (t.name.0.as_str(), t.methods.iter().map(|m| m.func.name.0.as_str()).collect())).collect();
    for imp in &p.impls {
        let target = if imp.target_tuple.is_some() {
            "()"
        } else if imp.target.0.ends_with(']') {
            "[]"
        } else if imp.generics.iter().any(|g| g.name.0 == imp.target.0) {
            "*"
        } else {
            &imp.target.0
        };
        let tr = imp.trait_name.as_ref().map(|t| t.0.as_str());
        // (also the methods that only have a default body in the trait)
        let defaults = tr.and_then(|t| supplied.get(t)).into_iter().flatten().copied();
        for m in imp.methods.iter().map(|m| base_method_name(&m.func.name.0)).chain(defaults) {
            have.entry((target.to_string(), m.to_string())).or_default().insert(tr.map(|t| plain_trait(t).to_string()));
        }
    }
    let mut renamed: HashSet<(String, String)> = HashSet::default();
    for ((_, m), traits) in have {
        if traits.len() > 1 {
            renamed.extend(traits.into_iter().flatten().filter(|t| !t.starts_with("std::core::")).map(|t| (t, m.clone())));
        }
    }
    if renamed.is_empty() {
        return SameNames::default();
    }
    let mut out = SameNames::default();
    for t in &mut p.traits {
        let tr = t.name.0.clone();
        for m in &mut t.methods {
            let name = &mut m.func.name.0;
            if renamed.contains(&(plain_trait(&tr).to_string(), name.clone())) {
                let new = new_name(name, &tr);
                let list = out.entry(name.clone()).or_default();
                if !list.iter().any(|(n, _)| *n == new) {
                    list.push((new.clone(), plain_trait(&tr).to_string()));
                }
                *name = new;
            }
        }
    }
    for imp in &mut p.impls {
        let Some((tr, _)) = &imp.trait_name else { continue };
        for m in &mut imp.methods {
            let name = &mut m.func.name.0;
            let base = base_method_name(name).to_string();
            if renamed.contains(&(plain_trait(tr).to_string(), base.clone())) {
                *name = format!("{}{}", new_name(&base, tr), &name[base.len()..]);
            }
        }
    }
    out.values_mut().for_each(|l| l.sort());
    // `(h as Pilot).fly()` says which one it is.
    crate::assoc_consts::walk_program(&mut Chosen(&out, p.consts.chosen.clone()), p);
    out
}
