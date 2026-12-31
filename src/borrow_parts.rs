//! Which part of a variable a borrow or a use touches: `p.pos` and `p.name` do not
//! meet, so one can be lent for changing while the other is used (Rust's disjoint
//! fields). A part is a path of steps: a field `x`, an element `[]` (which one is not
//! known, as in Rust) and the value behind a borrow `&T` `*`. The path ends where a
//! call gives the value (`Deref`, an indexer, a `List`): the call borrows all before it.

use super::*;

/// The fields of the variable that starts a place, and where it is written.
type Hint = Option<((usize, usize), Vec<String>)>;

enum Step<'e> {
    Field(&'e Spanned<String>),
    Elem,
    Behind,
}

/// The variable a place starts with and the steps from it.
fn steps(e: &Spanned<Expr>) -> Option<(&str, &Span, Vec<Step<'_>>)> {
    let (base, step) = match &e.0 {
        Expr::Var(n) => return Some((n, &e.1, Vec::new())),
        Expr::Field { base, field } => (base, Step::Field(field)),
        Expr::Index { base, .. } => (base, Step::Elem),
        Expr::Deref(x) => (x, Step::Behind),
        _ => return None,
    };
    let (name, at, mut out) = steps(base)?;
    out.push(step);
    Some((name, at, out))
}

/// The variable a place starts with, and where it is written.
pub(super) fn place_root(e: &Spanned<Expr>) -> Option<(&str, &Span)> {
    steps(e).map(|(name, at, _)| (name, at))
}

/// Whether two parts of one variable have something in common.
pub(super) fn parts_meet(a: &[String], b: &[String]) -> bool {
    a.iter().zip(b).all(|(x, y)| x == y)
}

/// A part of the variable `name` as it is written: `p.pos.x`, `p.items[..]`.
pub(super) fn part_text(name: &str, part: &[String]) -> String {
    let mut out = name.to_string();
    for s in part {
        match s.as_str() {
            "[]" => out.push_str("[..]"),
            // (`r.x` is written also for `(*r).x`)
            "*" => {}
            f => {
                out.push('.');
                out.push_str(f);
            }
        }
    }
    out
}

impl Checker<'_> {
    /// The part of its variable that the place `e` is. Empty: the whole variable.
    pub(super) fn part_of(&self, e: &Spanned<Expr>) -> Vec<String> {
        let Some((name, _, steps)) = steps(e) else { return Vec::new() };
        let Some(root) = self.lookup(name) else { return Vec::new() };
        let mut t = self.vars[root].ty.base;
        let mut out = Vec::new();
        for step in steps {
            // `r.x` through a borrow `&T r` is `(*r).x`.
            while let (Some((elem, _)), Step::Field(_) | Step::Elem) = (t.amp(), &step) {
                out.push("*".to_string());
                t = elem;
            }
            let (name, next) = match step {
                Step::Field(f) => {
                    let own = match t {
                        // The fields of a union share one place.
                        Type::Struct(id) => !crate::types::is_union(id) && self.field_ty(id, &f.0).is_some() && self.inner_member(id, f).is_none(),
                        Type::Tuple(_) => true,
                        _ => false,
                    };
                    let Some(ft) = self.member_of(t, f).filter(|_| own) else { break };
                    (f.0.clone(), ft.base)
                }
                Step::Elem => match t.elem().filter(|_| is_array_like(t)) {
                    Some(elem) => ("[]".to_string(), elem),
                    None => break,
                },
                Step::Behind => match t.amp() {
                    Some((elem, _)) => ("*".to_string(), elem),
                    None => break,
                },
            };
            out.push(name);
            t = next;
        }
        out
    }

    /// Notes that only a part of the variable at the start of `e` is used, while the
    /// place is checked from the outside in (`p` in `p.pos.x`). The result belongs to
    /// `leave_part`.
    pub(super) fn enter_part(&mut self, e: &Spanned<Expr>) -> Option<Hint> {
        let (_, at, _) = steps(e)?;
        let at = (at.start, at.end);
        if self.used_part.as_ref().is_some_and(|h| h.0 == at) {
            return None; // a longer place around this one
        }
        let part = self.part_of(e);
        Some(self.used_part.replace((at, part)))
    }

    pub(super) fn leave_part(&mut self, old: Option<Hint>) {
        if let Some(old) = old {
            self.used_part = old;
        }
    }

    /// The part used of the variable written at `span` (see `enter_part`).
    pub(super) fn part_at(&self, span: &Span) -> Vec<String> {
        self.used_part.as_ref().filter(|h| h.0 == (span.start, span.end)).map(|h| h.1.clone()).unwrap_or_default()
    }

    /// The part a write through `*p` changes: the place around it when it is known.
    pub(super) fn part_behind(&self, p: &Spanned<Expr>, star: &Span) -> Vec<String> {
        match (&self.used_part, steps(p)) {
            (Some((at, part)), Some((_, root, _))) if *at == (root.start, root.end) => part.clone(),
            _ => self.part_of(&(Expr::Deref(Box::new(p.clone())), star.clone())),
        }
    }
}
