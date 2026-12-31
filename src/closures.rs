//! Closures: lambdas that use variables of the function around them. Which
//! variables, how the lambda keeps them (borrowed for reading, borrowed for
//! changing, or given away to it), and calls of values with `Fn`, `FnMut`, `FnOnce`.

use crate::tables::{HashMap, HashSet};

use super::borrow_parts::place_root;
use super::*;
use crate::types::{Capture, Captured, Closure};

/// A part of a variable (see `borrow_parts`) and the place where it is used.
type PartUse = (Vec<String>, Span);

/// What the body of a lambda does with a variable from outside.
#[derive(Clone)]
pub(super) struct CaptureUse {
    /// The variable in the function around the lambda.
    outer: usize,
    /// The first use.
    used: Option<Span>,
    /// The parts that are changed or lent for changing.
    changed: Vec<PartUse>,
    /// The parts that are given away.
    moved: Vec<PartUse>,
    /// The parts that lambdas inside this one keep: the lambda, which of the things it
    /// keeps, and the part.
    inner: Vec<((usize, usize), usize, PartUse)>,
    /// A borrow of it is returned.
    returned: Option<Span>,
}

impl CaptureUse {
    fn new(outer: usize) -> Self {
        CaptureUse { outer, used: None, changed: Vec::new(), moved: Vec::new(), inner: Vec::new(), returned: None }
    }
}

/// The name under which a lambda knows the part of `name` it keeps (no variable of the
/// program can be called that).
fn part_name(name: &str, part: &[String]) -> String {
    std::iter::once(name).chain(part.iter().map(String::as_str)).collect::<Vec<_>>().join(".")
}

/// The variables used in a lambda that it does not declare itself, in the order of
/// their first use. (Also names of functions and globals: the caller sorts them out.)
#[derive(Default)]
struct FreeVars {
    scopes: Vec<HashSet<String>>,
    seen: HashSet<String>,
    out: Vec<Spanned<String>>,
    /// Lambdas around this place, with the one looked at.
    depth: usize,
    /// Every place in the lambda itself that starts with such a variable, as long as it
    /// is written (`p.pos.x`): the variable, where it is written, the place.
    places: Vec<(String, Span, Spanned<Expr>)>,
    /// `b.onClick()` with the place `b` (by its number in `places`): `onClick` may be a field.
    calls: Vec<(usize, Spanned<String>)>,
}

pub(super) fn free_vars(f: &Func) -> Vec<Spanned<String>> {
    look_through(f).out
}

/// Whether `move` only copies a value of type `t`: a borrow for changing is given away.
fn copied(t: Ty) -> bool {
    if t.is_ref() { t.reference != RefKind::Mut } else { t.is_copy() }
}

fn look_through(f: &Func) -> FreeVars {
    let mut v = FreeVars::default();
    v.func(f);
    v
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
        self.depth += 1;
        self.scopes.push(f.params.iter().map(|p| p.name.0.clone()).collect());
        self.block(&f.body);
        self.scopes.pop();
        self.depth -= 1;
    }

    /// A place as far as it is written; the indexes in it are looked through too.
    fn chain(&mut self, e: &Spanned<Expr>) -> bool {
        let Some((name, at)) = place_root(e) else { return false };
        self.uses(name, at);
        if self.depth == 1 && !self.scopes.iter().any(|s| s.contains(name)) {
            self.places.push((name.to_string(), at.clone(), e.clone()));
        }
        let mut e = e;
        loop {
            e = match &e.0 {
                Expr::Index { base, index } => {
                    self.expr(index);
                    base
                }
                Expr::Field { base: x, .. } | Expr::Deref(x) => x,
                _ => return true,
            };
        }
    }

    fn block(&mut self, b: &Block) {
        self.scopes.push(HashSet::default());
        b.iter().for_each(|s| self.stmt(s));
        self.scopes.pop();
    }

    fn arms(&mut self, arms: &[MatchArm]) {
        for a in arms {
            self.scopes.push(a.names().iter().map(|n| n.0.clone()).collect());
            self.block(&a.body);
            self.scopes.pop();
        }
    }

    fn place(&mut self, p: &Place) {
        self.chain(&p.to_expr());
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
                self.arms(arms);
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
                self.scopes.push(HashSet::default());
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
                self.scopes.push(HashSet::from_iter([var.0.clone()]));
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => self.expr(e),
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
            Stmt::Uninit { name, .. } => self.declare(&name.0),
            Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }

    fn expr(&mut self, e: &Spanned<Expr>) {
        if self.chain(e) {
            return;
        }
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
            Expr::Match { value, arms } => {
                self.expr(value);
                self.arms(arms);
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
            Expr::MethodCall { recv, args, path, method, .. } => {
                if !path {
                    let n = self.places.len();
                    let place = self.chain(recv);
                    if !place {
                        self.expr(recv);
                    } else if self.places.get(n).is_some_and(|p| p.2 .1 == recv.1) {
                        self.calls.push((n, method.clone()));
                    }
                }
                args.iter().for_each(|x| self.expr(x));
            }
            Expr::StructLit { fields, .. } => fields.iter().for_each(|(_, x)| self.expr(x)),
            Expr::Variant { args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(xs, _) => xs.iter().for_each(|x| self.expr(x)),
                VariantArgs::Named(xs) => xs.iter().for_each(|(_, x)| self.expr(x)),
            },
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Path { .. } | Expr::GenericFn { .. } => {}
        }
    }
}

impl Checker<'_> {
    pub(super) fn lambda(&mut self, f: &Func, whole: &Span) -> (Ty, Vec<Origin>) {
        let (params, ret) = self.resolve_signature(f);
        if ret.is_unknown() || params.iter().any(|p| p.is_unknown()) {
            return unknown();
        }
        // The variables of the function around it, by the order of their first use.
        let mut free = look_through(f);
        let used: Vec<(usize, Spanned<String>)> = free
            .out
            .drain(..)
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
                (Var { name: v.name.clone(), decl: v.decl.clone(), from_param: lends, param_bits: CLOSURE_BIT, param_marks: Vec::new(), ..*v }, self.states[*id].clone())
            })
            .collect();
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_vars = std::mem::take(&mut self.vars);
        let saved_states = std::mem::take(&mut self.states);
        let saved_loans = std::mem::take(&mut self.loans);
        let saved_live = std::mem::take(&mut self.live);
        let saved_ret = self.ret_ty;
        let saved_source = (self.ret_source, std::mem::take(&mut self.lenders));
        let saved_named = (self.ret_named.take(), self.ret_use.take(), std::mem::take(&mut self.lt_slots), std::mem::take(&mut self.lt_names));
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
        (self.ret_named, self.ret_use, self.lt_slots, self.lt_names) = saved_named;
        if used.is_empty() {
            // It uses nothing from outside: a plain function.
            return plain(t);
        }
        // `b.onClick()` with a field `onClick` uses only that field, like `(b.onClick)()`.
        for (n, method) in free.calls {
            if self.field_calls.contains(&(method.1.start, method.1.end)) {
                let place = &mut free.places[n].2;
                *place = field_of(place, &method);
            }
        }
        self.closure_value(f, whole, t, &used, &free.places, uses, lends)
    }

    /// Puts the variables from outside into the scope of the lambda's body.
    pub(super) fn enter_captures(&mut self) {
        for (v, state, outer) in std::mem::take(&mut self.outer_captures) {
            let id = self.vars.len();
            self.captured.insert(id, CaptureUse::new(outer));
            if let Some(s) = self.scopes.last_mut() {
                s.insert(v.name.clone(), id);
            }
            self.vars.push(v);
            self.states.push(state);
        }
        if !self.captured.is_empty() {
            // Its own scope, so that the parameters follow after it.
            self.scopes.push(HashMap::default());
        }
    }

    /// Notes what the body of a lambda does with a variable from outside.
    pub(super) fn note_capture(&mut self, id: usize, part: &[String], kind: Access, span: &Span) {
        let Some(u) = self.captured.get_mut(&id) else { return };
        u.used.get_or_insert_with(|| span.clone());
        match kind {
            Access::Read | Access::Borrow | Access::Addr => {}
            Access::Write | Access::BorrowMut | Access::AddrMut => {
                u.changed.push((part.to_vec(), span.clone()));
            }
            Access::Move => {
                u.moved.push((part.to_vec(), span.clone()));
            }
        }
    }

    /// What a lambda keeps of the variable `id`, like Rust 2021: every part it uses, by
    /// itself. A part inside another one is kept with it.
    fn kept_parts(&self, id: usize, by_move: bool, places: &[(String, Span, Spanned<Expr>)], u: &CaptureUse) -> Vec<(Vec<String>, Capture, Ty, Span)> {
        let name = &self.vars[id].name;
        let least = if by_move { Capture::Value } else { Capture::Ref };
        let most = |a: Capture, b: Capture| match (a, b) {
            (Capture::Value, _) | (_, Capture::Value) => Capture::Value,
            (Capture::Mut, _) | (_, Capture::Mut) => Capture::Mut,
            _ => Capture::Ref,
        };
        let mut uses: Vec<(Vec<String>, Capture, Span)> = places.iter().filter(|p| p.0 == *name).map(|(_, _, e)| (self.part_of(e), least, e.1.clone())).collect();
        uses.extend(u.inner.iter().map(|(_, _, (part, at))| (part.clone(), least, at.clone())));
        uses.extend(u.changed.iter().map(|(part, at)| (part.clone(), most(least, Capture::Mut), at.clone())));
        uses.extend(u.moved.iter().map(|(part, at)| (part.clone(), Capture::Value, at.clone())));
        for (part, mode, _) in &mut uses {
            part.truncate(self.kept_len(id, part, *mode));
        }
        let mut order: Vec<usize> = (0..uses.len()).collect();
        order.sort_by_key(|&i| uses[i].0.len());
        let mut kept: Vec<(usize, Capture)> = Vec::new();
        for i in order {
            match kept.iter_mut().find(|(k, _)| path_prefix(&uses[*k].0, &uses[i].0)) {
                Some((_, mode)) => *mode = most(*mode, uses[i].1),
                None => kept.push((i, uses[i].1)),
            }
        }
        kept.sort_by_key(|(i, _)| *i);
        kept.into_iter()
            .map(|(i, mode)| {
                let (part, _, at) = &uses[i];
                (part.clone(), mode, self.part_types(id, part).last().copied().unwrap_or(self.vars[id].ty), at.clone())
            })
            .collect()
    }

    /// The type after every step of a part of the variable `id`.
    fn part_types(&self, id: usize, part: &[String]) -> Vec<Ty> {
        let mut t = self.vars[id].ty;
        let mut out = Vec::new();
        for step in part {
            let next = match step.as_str() {
                "[]" => None,
                "*" => t.base.amp().map(|(elem, _)| Ty::value(elem)),
                f => self.member_of(t.base, &(f.to_string(), 0..0)),
            };
            let Some(next) = next else { break };
            out.push(next);
            t = next;
        }
        out
    }

    /// The part of the variable `id` as a place.
    fn kept_place(&self, id: usize, part: &[String]) -> PlaceInfo {
        let types = self.part_types(id, part);
        let before = |i: usize| if i == 0 { self.vars[id].ty } else { types[i - 1] };
        // Every borrow on the way, and whether it is only for reading.
        let borrows: Vec<bool> = (0..types.len())
            .filter_map(|i| match before(i).base.amp() {
                Some((_, w)) if part[i] == "*" => Some(!w),
                _ => types[i].is_ref().then_some(types[i].reference == RefKind::Shared),
            })
            .collect();
        PlaceInfo { root: id, part: part.to_vec(), ty: types.last().copied().unwrap_or(self.vars[id].ty), via_borrow: !borrows.is_empty(), via_read: borrows.contains(&true), packed: None }
    }

    /// How many steps of a part a lambda can keep by itself.
    fn kept_len(&self, id: usize, part: &[String], mode: Capture) -> usize {
        let var = self.vars[id].ty;
        let types = self.part_types(id, part);
        let owned = mode == Capture::Value;
        if owned && var.is_ref() {
            return 0; // the borrow itself is given on
        }
        let mut n = types.len();
        let before = |i: usize| if i == 0 { var } else { types[i - 1] };
        for i in 0..types.len() {
            let packed = matches!(before(i).base, Type::Struct(s) if crate::types::is_packed(s));
            if packed || owned && part[i] == "*" {
                n = i;
                break;
            }
            if owned && types[i].is_ref() {
                n = i + 1; // the borrow in the field (`&'a Player p;`) is given on
                break;
            }
        }
        if owned && n > 0 && !copied(types[n - 1]) {
            // Nothing is taken out of a value that cleans itself up.
            n = (0..n).find(|&i| crate::types::implements(before(i).base, "std::core::Drop")).unwrap_or(n);
        }
        while n > 0 && part[n - 1] == "*" {
            n -= 1;
        }
        n
    }

    /// The closure itself: takes or borrows the variables its body uses, as if they
    /// were written where the lambda is.
    #[allow(clippy::too_many_arguments)]
    fn closure_value(&mut self, f: &Func, whole: &Span, sig: Type, used: &[(usize, Spanned<String>)], places: &[(String, Span, Spanned<Expr>)], uses: HashMap<usize, CaptureUse>, lends: Option<Span>) -> (Ty, Vec<Origin>) {
        let by_outer: HashMap<usize, CaptureUse> = uses.into_values().map(|u| (u.outer, u)).collect();
        let mut origins = Vec::new();
        let mut captures = Vec::new();
        let (mut changes, mut gives) = (None, None);
        let key = (whole.start, whole.end);
        for (id, (name, first)) in used {
            let id = *id;
            let u = by_outer.get(&id).cloned().unwrap_or(CaptureUse::new(id));
            let first = u.used.clone().unwrap_or(first.clone());
            let ty = self.vars[id].ty;
            if ty.is_unknown() {
                return unknown();
            }
            if self.vars[id].global.is_some() {
                // A `const` of the function around it: only its value is read.
                captures.push(Captured { name: name.clone(), key: name.clone(), ty, mode: Capture::Ref });
                continue;
            }
            if let Some((part, m)) = u.moved.first() {
                gives.get_or_insert((m.clone(), part_text(name, part)));
            }
            if let Some((part, c)) = u.changed.first() {
                changes.get_or_insert((c.clone(), part_text(name, part)));
            }
            if matches!(self.states[id], VarState::Unset(_) | VarState::MaybeUnset(_) | VarState::Moved(_) | VarState::MaybeMoved(_) | VarState::Dangling(..)) && !self.check_not_moved(id, &first) {
                return unknown();
            }
            let parts = self.kept_parts(id, f.by_move, places, &u);
            let covers = |part: &[String]| parts.iter().find(|p| path_prefix(&p.0, part)).map(|p| p.0.clone()).unwrap_or_default();
            for (_, at, e) in places.iter().filter(|p| p.0 == *name) {
                let part = covers(&self.part_of(e));
                let at = (at.start, at.end);
                if part.is_empty() { self.capture_uses.remove(&at) } else { self.capture_uses.insert(at, part) };
            }
            // The lambdas inside take their parts from what this one keeps.
            for (lambda, i, (part, _)) in &u.inner {
                let kept = covers(part);
                self.capture_from.insert((*lambda, *i), (part_name(name, &kept), part[kept.len()..].to_vec()));
            }
            for (part, mode, ty, place) in parts {
                let name = part_text(name, &part);
                let at = if part.is_empty() { first.clone() } else { place };
                let i = captures.len();
                self.capture_from.insert((key, i), (self.vars[id].name.clone(), part.clone()));
                if let Some(outer) = self.captured.get_mut(&id) {
                    outer.inner.push((key, i, (part.clone(), at.clone())));
                }
                let mode = if mode == Capture::Value {
                    if copied(ty) {
                        self.access_part(id, &part, Access::Read, &at);
                        origins.extend(self.origins_of(id));
                    } else {
                        // A value, or a borrow for changing: only one can have it (like Rust).
                        if !self.check_part_not_moved(id, &part, &at, false) {
                            return unknown();
                        }
                        self.access_part(id, &part, Access::Move, &at);
                        origins.extend(self.origins_of(id));
                        self.part_given(id, part.clone(), &at);
                    }
                    Capture::Value
                } else {
                    let info = self.kept_place(id, &part);
                    origins.extend(self.root_origins(&info, mode == Capture::Mut, &at));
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
                captures.push(Captured { name, key: part_name(&self.vars[id].name, &part), ty, mode });
            }
        }
        if let (Some(at), Some((c, name))) = (&lends, changes.as_ref().or(gives.as_ref())) {
            self.err(at, "a closure that changes or gives away what it uses cannot return a borrow of it")
                .note(c.clone(), format!("`{name}` is changed or given away here"))
                .help("return a new value (`own ... fn(...)`)");
        }
        let kind = if gives.is_some() { 2 } else if changes.is_some() { 1 } else { 0 };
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
