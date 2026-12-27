//! Two-phase borrows of the receiver of a `mut this` method, like Rust: in
//! `list.push(list.len())` the arguments may still read `list`, because the borrow
//! for changing is only reserved until the method is called.

use super::*;

impl Checker {
    /// Whether the receiver is reached without a call: a variable, its fields, the
    /// elements of an array or a slice, what a borrow points to. `derefMut` of a wrapper
    /// and `indexMut` run before the arguments, so they borrow for changing at once.
    pub(super) fn plain_receiver(&self, e: &Spanned<Expr>) -> bool {
        let at = (e.1.start, e.1.end);
        match &e.0 {
            Expr::Var(_) => true,
            Expr::Field { base, field } => !self.derefs.contains_key(&(field.1.start, field.1.end)) && self.plain_receiver(base),
            Expr::Index { base, index } => {
                let key = (index.1.start, index.1.end);
                // (A `List` gives its elements through a method of its own, so it is not one.)
                let direct = self.expr_place(&base.0).is_some_and(|p| is_array_like(p.ty.base));
                direct && !self.index_calls.contains_key(&key) && !self.index_derefs.contains_key(&key) && !self.derefs.contains_key(&at) && self.plain_receiver(base)
            }
            Expr::Deref(x) => !self.derefs.contains_key(&at) && self.plain_receiver(x),
            _ => false,
        }
    }

    /// The arguments are evaluated and the method is called now: the borrows of the
    /// receiver (loans with the numbers `reserved`) are for changing from here on, so
    /// no argument may keep a borrow of it (`v.add(v)`).
    pub(super) fn activate(&mut self, reserved: std::ops::Range<usize>, origins: &[Origin]) {
        let mutable: HashSet<usize> = origins
            .iter()
            .filter_map(|o| match o {
                Origin::Local { target, mutable: true, .. } => Some(*target),
                _ => None,
            })
            .collect();
        for l in self.loans.iter_mut().filter(|l| reserved.contains(&l.id)) {
            l.mutable = mutable.contains(&l.target);
        }
        let kept: Option<Loan> = self.loans.iter().find(|l| l.id >= reserved.end && l.holder.is_none() && mutable.contains(&l.target)).cloned();
        let Some(l) = kept else { return };
        let recv = self.loans.iter().find(|r| reserved.contains(&r.id) && r.target == l.target).map(|r| r.span.clone());
        let name = self.vars[l.target].name.clone();
        let e = self.err(&l.span, format!("cannot lend `{name}` because it is lent for changing"));
        e.label(format!("the method still uses this borrow of `{name}`"));
        if let Some(r) = recv {
            e.note(r, "the method changes it");
        }
        e.help(format!("the arguments may read `{name}` (`{name}.len()`), but not keep a borrow of it; pass a copy"));
    }
}
