//! Clean-up and borrows (Rust's drop check): `drop` of a value may use what the
//! value borrows, so that must still be alive when the value ends.

use super::*;

const DROP: &str = "std::core::Drop";
const NO_DROP: &str = "std::core::NoDrop";

impl Checker {
    /// Whether cleaning up a value of type `t` may use something it borrows: the
    /// type, or a part that is cleaned up with it, has `Drop` and keeps a borrow.
    pub(super) fn drop_reads(&self, t: Type) -> bool {
        self.drop_reads_in(t, &[], &mut Vec::new())
    }

    /// The same without the fields that were given away (their paths).
    fn drop_reads_in(&self, t: Type, given: &[&[String]], seen: &mut Vec<Type>) -> bool {
        if given.iter().any(|p| p.is_empty()) || seen.contains(&t) {
            return false;
        }
        let parts = match t {
            Type::Struct(id) => {
                if crate::types::has_impl(t, NO_DROP) {
                    return false;
                }
                if crate::types::has_impl(t, DROP) {
                    return carries_borrow(t) || self.keeps_receiver(t);
                }
                if crate::types::is_union(id) {
                    return false;
                }
                if !given.is_empty() {
                    // Part of it was given away: only the other fields are cleaned up.
                    let Some(info) = self.structs.get(&id) else { return true };
                    return info.fields.iter().any(|(name, ft)| {
                        let inner: Vec<&[String]> = given.iter().filter(|p| p[0] == *name).map(|p| &p[1..]).collect();
                        self.drop_reads_in(ft.base, &inner, seen)
                    });
                }
                crate::types::struct_fields(id)
            }
            Type::Enum(id) => enum_payloads(id),
            Type::Tuple(id) => tuple_elems(id),
            Type::Array(_) => t.elem().into_iter().collect(),
            Type::Result(id) => vec![result_types(id).0, result_types(id).1],
            Type::Closure(id) => crate::types::closure(id)
                .captures
                .into_iter()
                .filter(|c| c.mode == crate::types::Capture::Value && !c.ty.is_ref())
                .map(|c| c.ty.base)
                .collect(),
            _ => return false,
        };
        seen.push(t);
        parts.into_iter().any(|p| self.drop_reads_in(p, &[], seen))
    }

    /// Whether the holder of the borrow still has the value whose clean-up may use it.
    pub(super) fn drop_uses(&self, l: &Loan) -> bool {
        let Some(h) = l.holder.filter(|_| l.dropped) else { return false };
        match &self.states[h] {
            VarState::Moved(_) | VarState::Unset(_) => false,
            VarState::Partial(parts) => {
                let given: Vec<&[String]> = parts.iter().filter(|p| !p.maybe).map(|p| p.path.as_slice()).collect();
                self.drop_reads_in(self.vars[h].ty.base, &given, &mut Vec::new())
            }
            _ => true,
        }
    }

    /// The variables for which `ends` is true end here, the last declared first:
    /// reports a value that is cleaned up later than a variable it borrows.
    pub(super) fn check_clean_up(&mut self, ends: &dyn Fn(usize) -> bool) {
        let mut bad: Vec<(usize, usize, Span)> = Vec::new();
        for l in self.loans.iter().filter(|l| l.dropped && !l.reborrow) {
            let Some(h) = l.holder else { continue };
            let (late, target) = (!ends(h) || h < l.target, &self.vars[l.target]);
            if ends(l.target) && late && target.global.is_none() && !target.ty.is_ref() && !self.captured.contains_key(&l.target) && self.drop_uses(l) {
                bad.push((h, l.target, l.span.clone()));
            }
        }
        for (h, target, at) in bad {
            let (hn, tn) = (self.vars[h].name.clone(), self.vars[target].name.clone());
            let (hd, td) = (self.vars[h].decl.clone(), self.vars[target].decl.clone());
            let msg = format!("`{hn}` borrows `{tn}`, which ends before `{hn}` is cleaned up");
            // Once for the two variables: a block may be left at more places.
            if self.errors.iter().any(|d| d.msg == msg && d.notes.iter().any(|n| n.0 == td)) {
                continue;
            }
            self.err(&at, msg)
                .label(format!("`{tn}` is borrowed here"))
                .note(hd, format!("the clean-up of `{hn}` (`Drop`) may still use what it borrows"))
                .note(td, format!("`{tn}` is declared later, so it ends first"))
                .help(format!("declare `{tn}` before `{hn}`: variables end in reverse order of their declaration"));
        }
    }

    /// Ends the innermost scope: its variables are cleaned up and what they borrow
    /// is free again.
    pub(super) fn leave_scope(&mut self) {
        let ended: HashSet<usize> = self.scopes.pop().unwrap().values().copied().collect();
        self.check_clean_up(&|v| ended.contains(&v));
        self.loans.retain(|l| !l.holder.is_some_and(|h| ended.contains(&h)));
        self.end_targets(&|v| ended.contains(&v));
    }

    /// A variable that borrows one of the ended variables and is declared outside of
    /// them cannot be used any more (`t = s;` with `s` declared inside the block).
    pub(super) fn end_targets(&mut self, ends: &dyn Fn(usize) -> bool) {
        let dangling: Vec<(usize, usize)> = self
            .loans
            .iter()
            // A borrow of a borrow only keeps that variable from being used meanwhile.
            .filter(|l| ends(l.target) && !l.reborrow && !self.vars[l.target].ty.is_ref())
            .filter_map(|l| l.holder.map(|h| (h, l.target)))
            .collect();
        for (h, target) in dangling {
            self.states[h] = VarState::Dangling(self.vars[target].name.clone(), self.vars[target].decl.clone());
        }
        self.loans.retain(|l| !ends(l.target));
    }
}
