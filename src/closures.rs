//! Closures: lambdas that use variables of the function around them. Which
//! variables, how the lambda keeps them (borrowed for reading, borrowed for
//! changing, or given away to it), and calls of values with `Fn`, `FnMut`, `FnOnce`.

use std::collections::{HashMap, HashSet};

use super::*;
use crate::types::{Capture, Captured, Closure};

/// What the body of a lambda does with a variable from outside.
#[derive(Clone)]
pub(super) struct CaptureUse {
    /// The variable in the function around the lambda.
    outer: usize,
    /// The first use.
    used: Option<Span>,
    /// The first place that changes it or lends it for changing.
    changed: Option<Span>,
    /// The place that gives it away.
    moved: Option<Span>,
    /// A borrow of it is returned.
    returned: Option<Span>,
}

/// The variables used in a lambda that it does not declare itself, in the order of
/// their first use. (Also names of functions and globals: the caller sorts them out.)
#[derive(Default)]
struct FreeVars {
    scopes: Vec<HashSet<String>>,
    seen: HashSet<String>,
    out: Vec<Spanned<String>>,
}

pub(super) fn free_vars(f: &Func) -> Vec<Spanned<String>> {
    let mut v = FreeVars::default();
    v.func(f);
    v.out
}

impl FreeVars {
    fn declare(&mut self, name: &str) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string());
        }
    }

    fn uses(&mut self, name: &str, span: &Span) {
        if !self.scopes.iter().any(|s| s.contains(name)) && self.seen.insert(name.to_string()) {
            self.out.push((name.to_string(), span.clone()));
        }
    }

    fn func(&mut self, f: &Func) {
        self.scopes.push(f.params.iter().map(|p| p.name.0.clone()).collect());
        self.block(&f.body);
        self.scopes.pop();
    }

    fn block(&mut self, b: &Block) {
        self.scopes.push(HashSet::new());
        b.iter().for_each(|s| self.stmt(s));
        self.scopes.pop();
    }

    fn place(&mut self, p: &Place) {
        self.uses(&p.root.0, &p.root.1);
        for seg in &p.path {
            if let Seg::Index(i, _) = seg {
                self.expr(i);
            }
        }
    }

    fn stmt(&mut self, (s, _): &Spanned<Stmt>) {
        match s {
            Stmt::Let { name, value, .. } | Stmt::Const { name, value, .. } => {
                self.expr(value);
                self.declare(&name.0);
            }
            Stmt::LetTuple { names, value } => {
                self.expr(value);
                names.iter().for_each(|(_, n)| self.declare(&n.0));
            }
            Stmt::Match { value, arms } => {
                self.expr(value);
                for a in arms {
                    self.scopes.push(a.bindings.names().iter().map(|n| n.0.clone()).collect());
                    self.block(&a.body);
                    self.scopes.pop();
                }
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    match &o.place {
                        Some(p) => self.place(p),
                        None => self.expr(&o.value),
                    }
                }
            }
            Stmt::Assign { target, value } => {
                self.expr(value);
                self.place(target);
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
                self.scopes.push(HashSet::new());
                init.iter().for_each(|s| self.stmt(s));
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.block(body);
                step.iter().for_each(|s| self.stmt(s));
                self.scopes.pop();
            }
            Stmt::Foreach { var, iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => self.expr(e),
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                }
                self.scopes.push(HashSet::from([var.0.clone()]));
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) => self.expr(e),
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
            Stmt::Uninit { name, .. } => self.declare(&name.0),
            Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }

    fn expr(&mut self, e: &Spanned<Expr>) {
        match &e.0 {
            Expr::Var(n) | Expr::Spread(n) => self.uses(n, &e.1),
            Expr::MutRef(p) | Expr::IncDec { place: p, .. } => self.place(p),
            Expr::Lambda(f) => self.func(f),
            Expr::Own(x) | Expr::MutOf(x) | Expr::Unary(_, x) | Expr::Try(x) | Expr::Deref(x) => self.expr(x),
            Expr::Legacy { inner: x, .. } | Expr::Cast { inner: x, .. } | Expr::AddrOf { inner: x, .. } | Expr::PtrCast { inner: x, .. } | Expr::DerefIncDec { target: x, .. } | Expr::Field { base: x, .. } => self.expr(x),
            Expr::Binary(a, _, b) | Expr::Index { base: a, index: b } => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Ternary(a, b, c) | Expr::Slice { base: a, lo: b, hi: c, .. } => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Tuple(xs) | Expr::Array(xs) => xs.iter().for_each(|x| self.expr(x)),
            Expr::Call(f, args) => {
                self.expr(f);
                args.iter().for_each(|x| self.expr(x));
            }
            Expr::ArrayRepeat { value, counts } => {
                self.expr(value);
                counts.iter().for_each(|x| self.expr(x));
            }
            Expr::MethodCall { recv, args, path, .. } => {
                if !path {
                    self.expr(recv);
                }
                args.iter().for_each(|x| self.expr(x));
            }
            Expr::StructLit { fields, .. } => fields.iter().for_each(|(_, x)| self.expr(x)),
            Expr::Variant { args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(xs, _) => xs.iter().for_each(|x| self.expr(x)),
                VariantArgs::Named(xs) => xs.iter().for_each(|(_, x)| self.expr(x)),
            },
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Dollar | Expr::Undefined | Expr::Path { .. } | Expr::GenericFn { .. } => {}
        }
    }
}

impl Checker {
    pub(super) fn lambda(&mut self, f: &Func, whole: &Span) -> (Ty, Vec<Origin>) {
        let (params, ret) = self.resolve_signature(f);
        if ret.is_unknown() || params.iter().any(|p| p.is_unknown()) {
            return unknown();
        }
        // The variables of the function around it, by the order of their first use.
        let used: Vec<(usize, Spanned<String>)> = free_vars(f)
            .into_iter()
            .filter_map(|n| self.lookup(&n.0).filter(|_| !self.global_ids.contains_key(&n.0)).map(|id| (id, n)))
            .collect();
        if ret.is_ref() && !params.iter().any(|p| p.is_ref()) && used.is_empty() {
            self.err(&f.ret.1, "without `own` a lambda returns a borrow, so it needs a borrowed parameter")
                .help(format!("write `own {} fn(...)` to return a new value", ret.base));
            return unknown();
        }
        for (id, (n, at)) in &used {
            if self.pack_vars.contains(id) {
                self.err(at, format!("a lambda cannot use the pack `{n}`"))
                    .help("give its values on with `args...` in the function itself");
                return unknown();
            }
        }
        let t = intern_fn(params.clone(), ret);

        // The body is checked like a separate function, which sees these variables too.
        let inner: Vec<(Var, VarState)> = used
            .iter()
            .map(|(id, _)| {
                let v = &self.vars[*id];
                let lends = v.global.is_none() && (v.ty.is_ref() || carries_borrow(v.ty.base));
                (Var { name: v.name.clone(), decl: v.decl.clone(), from_param: lends, param_bits: CLOSURE_BIT, ..*v }, self.states[*id].clone())
            })
            .collect();
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_vars = std::mem::take(&mut self.vars);
        let saved_states = std::mem::take(&mut self.states);
        let saved_loans = std::mem::take(&mut self.loans);
        let saved_live = std::mem::take(&mut self.live);
        let saved_ret = self.ret_ty;
        let saved_source = (self.ret_source, std::mem::take(&mut self.lenders));
        let saved_named = self.ret_named.take();
        let saved_loops = std::mem::take(&mut self.loops);
        let saved_dollar = std::mem::take(&mut self.dollar);
        let saved_packs = (std::mem::take(&mut self.pack_vars), std::mem::take(&mut self.const_param_vars));
        let saved_flags = (std::mem::take(&mut self.mut_arg), std::mem::take(&mut self.str_arg), std::mem::take(&mut self.marker_optional), self.own_lit_site.take(), self.own_lit_ty.take());
        let saved_uses = std::mem::take(&mut self.captured);
        let saved_lends = std::mem::take(&mut self.closure_lends);
        let saved_reads = (std::mem::take(&mut self.match_reads), std::mem::take(&mut self.match_copies));
        self.outer_captures = inner.into_iter().zip(&used).map(|((v, s), (outer, _))| (v, s, *outer)).collect();

        self.lambda_depth += 1;
        self.run_body(f, None, params, ret);
        self.lambda_depth -= 1;

        let uses = std::mem::replace(&mut self.captured, saved_uses);
        let lends = std::mem::replace(&mut self.closure_lends, saved_lends);
        (self.match_reads, self.match_copies) = saved_reads;
        (self.mut_arg, self.str_arg, self.marker_optional, self.own_lit_site, self.own_lit_ty) = saved_flags;
        (self.pack_vars, self.const_param_vars) = saved_packs;
        self.dollar = saved_dollar;
        self.loops = saved_loops;
        self.scopes = saved_scopes;
        self.vars = saved_vars;
        self.states = saved_states;
        self.loans = saved_loans;
        self.live = saved_live;
        self.ret_ty = saved_ret;
        (self.ret_source, self.lenders) = saved_source;
        self.ret_named = saved_named;
        if used.is_empty() {
            // It uses nothing from outside: a plain function.
            return plain(t);
        }
        self.closure_value(f, whole, t, &used, uses, lends)
    }

    /// Puts the variables from outside into the scope of the lambda's body.
    pub(super) fn enter_captures(&mut self) {
        for (v, state, outer) in std::mem::take(&mut self.outer_captures) {
            let id = self.vars.len();
            self.captured.insert(id, CaptureUse { outer, used: None, changed: None, moved: None, returned: None });
            if let Some(s) = self.scopes.last_mut() {
                s.insert(v.name.clone(), id);
            }
            self.vars.push(v);
            self.states.push(state);
        }
        if !self.captured.is_empty() {
            // Its own scope, so that the parameters follow after it.
            self.scopes.push(HashMap::new());
        }
    }

    /// Notes what the body of a lambda does with a variable from outside.
    pub(super) fn note_capture(&mut self, id: usize, kind: Access, span: &Span) {
        let Some(u) = self.captured.get_mut(&id) else { return };
        u.used.get_or_insert_with(|| span.clone());
        match kind {
            Access::Read | Access::Borrow | Access::Addr => {}
            Access::Write | Access::BorrowMut | Access::AddrMut => {
                u.changed.get_or_insert_with(|| span.clone());
            }
            Access::Move => {
                u.moved.get_or_insert_with(|| span.clone());
            }
        }
    }

    /// The closure itself: takes or borrows the variables its body uses, as if they
    /// were written where the lambda is.
    fn closure_value(&mut self, f: &Func, whole: &Span, sig: Type, used: &[(usize, Spanned<String>)], uses: HashMap<usize, CaptureUse>, lends: Option<Span>) -> (Ty, Vec<Origin>) {
        let by_outer: HashMap<usize, CaptureUse> = uses.into_values().map(|u| (u.outer, u)).collect();
        let mut origins = Vec::new();
        let mut captures = Vec::new();
        let (mut changes, mut gives) = (None, None);
        for (id, (name, first)) in used {
            let id = *id;
            let u = by_outer.get(&id).cloned().unwrap_or(CaptureUse { outer: id, used: None, changed: None, moved: None, returned: None });
            let at = u.used.clone().unwrap_or(first.clone());
            let ty = self.vars[id].ty;
            if ty.is_unknown() {
                return unknown();
            }
            if self.vars[id].global.is_some() {
                // A `const` of the function around it: only its value is read.
                captures.push(Captured { name: name.clone(), ty, mode: Capture::Ref });
                continue;
            }
            if let Some(m) = &u.moved {
                gives.get_or_insert((m.clone(), name.clone()));
            }
            if let Some(c) = &u.changed {
                changes.get_or_insert((c.clone(), name.clone()));
            }
            if matches!(self.states[id], VarState::Unset(_) | VarState::MaybeUnset(_) | VarState::Moved(_) | VarState::MaybeMoved(_) | VarState::Dangling(..)) && !self.check_not_moved(id, &at) {
                return unknown();
            }
            let mode = if f.by_move || u.moved.is_some() {
                Capture::Value
            } else if u.changed.is_some() {
                Capture::Mut
            } else {
                Capture::Ref
            };
            let mode = if mode == Capture::Value {
                if ty.reference == RefKind::Mut || matches!(ty.base.amp(), Some((_, true))) {
                    // A borrow for changing is lent on to the closure.
                    if ty.is_ref() {
                        origins.extend(self.root_origins(id, true, &at));
                    } else {
                        self.access(id, Access::BorrowMut, &at);
                        origins.extend(self.origins_of(id));
                        origins.push(Origin::Local { target: id, mutable: true, span: at.clone(), reborrow: true });
                    }
                } else if ty.is_ref() || ty.is_copy() {
                    self.access(id, Access::Read, &at);
                    origins.extend(self.origins_of(id));
                } else {
                    if !self.check_not_moved(id, &at) {
                        return unknown();
                    }
                    self.access(id, Access::Move, &at);
                    origins.extend(self.origins_of(id));
                    self.states[id] = VarState::Moved(at.clone());
                }
                Capture::Value
            } else {
                origins.extend(self.root_origins(id, mode == Capture::Mut, &at));
                if carries_borrow(ty.base) {
                    origins.extend(self.origins_of(id));
                }
                mode
            };
            // What the closure keeps itself ends with it, so it cannot be lent out.
            if let (Some(r), Capture::Value, false) = (&u.returned, mode, ty.is_ref()) {
                self.err(r, format!("a closure cannot return a borrow of `{name}`, which it keeps"))
                    .label(format!("`{name}` was given away to the closure and ends with it"))
                    .help("return a new value (`own ... fn(...)`), or let the closure only borrow the variable (without `move`)");
            }
            captures.push(Captured { name: name.clone(), ty, mode });
        }
        if let (Some(at), Some((c, name))) = (&lends, changes.as_ref().or(gives.as_ref())) {
            self.err(at, "a closure that changes or gives away what it uses cannot return a borrow of it")
                .note(c.clone(), format!("`{name}` is changed or given away here"))
                .help("return a new value (`own ... fn(...)`)");
        }
        let kind = if gives.is_some() { 2 } else if changes.is_some() { 1 } else { 0 };
        let key = (whole.start, whole.end);
        let t = crate::types::intern_closure(key, Closure { sig, captures, kind, lends: lends.is_some() });
        self.closures.insert(key, t);
        self.call_carried.insert(key, origins.clone());
        (Ty::value(t), origins)
    }

    /// A borrow of a variable from outside is returned from a lambda: the result of a
    /// call then borrows what the closure does. Returns whether it is such a variable.
    pub(super) fn returns_captured(&mut self, id: usize, mutable: bool, span: &Span) -> bool {
        let name = self.vars[id].name.clone();
        let Some(u) = self.captured.get_mut(&id) else { return false };
        u.returned.get_or_insert_with(|| span.clone());
        self.returns_closure_part(mutable, &name, span);
        true
    }

    /// Like `returns_captured`, for what a variable from outside borrows itself.
    pub(super) fn returns_closure_part(&mut self, mutable: bool, name: &str, span: &Span) {
        if mutable {
            self.err(span, format!("a closure cannot lend {name} for changing to its caller"))
                .help("two calls would give two borrows for changing of the same value; change it inside the lambda, or give it to the lambda as a parameter");
        }
        self.closure_lends.get_or_insert_with(|| span.clone());
    }

    /// Whether `value` is a function written in place (`void fn() => ...`, `show`):
    /// given to a `mut F` parameter without a mark, like a value to an `own` one.
    pub(super) fn is_new_fn(&self, value: &Spanned<Expr>) -> bool {
        match &value.0 {
            Expr::Lambda(_) => true,
            Expr::Var(n) => self.lookup(n).is_none() && self.fn_types.contains_key(n),
            Expr::Path { ty, name, .. } => self.fn_types.contains_key(&format!("{}::{}", ty.0, name.0)),
            _ => false,
        }
    }

    /// The closure `callee` is called now: it is only read (`Fn`), lent for changing
    /// (`FnMut`) or given away (`FnOnce`). Gives its borrows for the time of the call.
    pub(super) fn call_closure(&mut self, callee: &Spanned<Expr>, t: Type, kind: usize) -> Vec<Origin> {
        let place = expr_to_place(callee);
        if place.is_none() && !is_deref_place(&callee.0) {
            return Vec::new();
        }
        if matches!(t, Type::Closure(id) if crate::types::closure(id).lends) {
            self.callee_carried = Some(self.carried(callee));
        }
        match kind {
            0 => {
                self.check_expr(callee, None, Ctx::Bind);
            }
            1 => {
                let e = match place {
                    Some(p) => Expr::MutRef(p),
                    None => Expr::MutOf(Box::new(callee.clone())),
                };
                self.mut_arg = true;
                self.check_expr(&(e, callee.1.clone()), None, Ctx::Bind);
                self.mut_arg = false;
            }
            _ if t.is_copy() => {}
            _ => {
                self.check_expr(&(Expr::Own(Box::new(callee.clone())), callee.1.clone()), None, Ctx::Own);
                self.take_origins();
                return Vec::new();
            }
        }
        self.take_origins()
    }
}
