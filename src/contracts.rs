//! Contracts of functions: `req` (what must hold at the call) and `ens` (what holds
//! at the return). For now their names and types are checked and nothing else: the
//! conditions are checked in a copy of the program, so whatever the checker notes
//! about them can never reach the interpreter or the native compiler.

use super::*;
use crate::ast::{expr_to_place, Contracts, RESULT};

/// Checks the conditions of all contracts: the warnings, or the errors, found in them.
pub(super) fn check(program: &Program) -> Result<Vec<Diag>, Vec<Diag>> {
    let methods = program.impls.iter().flat_map(|i| i.methods.iter().map(|m| &m.func));
    let clauses: Vec<&Contracts> = program.funcs.iter().chain(methods).map(|f| &f.contracts).filter(|c| c.span.is_some()).collect();
    if clauses.is_empty() {
        return Ok(Vec::new());
    }
    let mut errors = Vec::new();
    for c in clauses.iter().flat_map(|c| c.req.iter().chain(&c.ens)) {
        only_reads(c, &mut errors);
    }
    let spans: Vec<Span> = clauses.iter().filter_map(|c| c.span.clone()).collect();
    // What is wrong elsewhere is reported by the check of the program itself.
    let inside = |d: &Diag| spans.iter().any(|s| s.start <= d.span.start && d.span.end <= s.end);
    let mut copy = program.clone();
    let funcs = copy.funcs.iter_mut();
    let methods = copy.impls.iter_mut().flat_map(|i| &mut i.methods).map(|m| &mut m.func);
    let defaults = copy.traits.iter_mut().flat_map(|t| &mut t.methods).map(|m| &mut m.func);
    for f in funcs.chain(methods).chain(defaults) {
        let c = std::mem::take(&mut f.contracts);
        f.body = vec![conditions(c.req), conditions(c.ens)];
        f.contracts.checking = true;
    }
    match check_program(copy) {
        Ok((_, info)) if errors.is_empty() => Ok(info.warnings.into_iter().filter(inside).collect()),
        Ok(_) => Err(errors),
        Err(found) => {
            // (what `only_reads` found is said once)
            let seen: Vec<Span> = errors.iter().map(|d| d.span.clone()).collect();
            errors.extend(found.into_iter().filter(inside).filter(|d| !seen.iter().any(|s| s.start <= d.span.start && d.span.end <= s.end)));
            errors.sort_by_key(|d| d.span.start);
            if errors.is_empty() { Ok(Vec::new()) } else { Err(errors) }
        }
    }
}

/// The conditions as statements the checker knows: `if (a) { } if (b) { }`.
fn conditions(conds: Vec<Spanned<Expr>>) -> Spanned<Stmt> {
    let at = conds.first().map_or(0..0, |c| c.1.start..conds.last().unwrap().1.end);
    let ifs = conds.into_iter().map(|cond| {
        let span = cond.1.clone();
        (Stmt::If { cond, then_block: Vec::new(), else_block: None }, span)
    });
    (Stmt::Block(ifs.collect()), at)
}

/// A condition is not run, so it must not change anything, give a value away or return.
fn only_reads(e: &Spanned<Expr>, out: &mut Vec<Diag>) {
    let mut fail = |what: &str| {
        let mut d = Diag::new(e.1.clone(), format!("a condition of a contract cannot {what}"));
        d.help("a condition only reads: it says what holds, it does not do anything");
        out.push(d);
    };
    match &e.0 {
        Expr::IncDec { .. } | Expr::DerefIncDec { .. } => return fail("change a value"),
        Expr::MutRef(_) | Expr::MutOf(_) | Expr::AddrOf { mutable: true, .. } | Expr::Slice { mutable: true, .. } => return fail("lend a value for changing"),
        Expr::Own(x) if expr_to_place(x).is_some() => return fail("give a value away"),
        Expr::Try(_) => return fail("return from the function with `try`"),
        _ => {}
    }
    let mut all = |es: &[&Spanned<Expr>]| es.iter().for_each(|x| only_reads(x, out));
    match &e.0 {
        Expr::Spread(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Char(_) | Expr::Var(_) | Expr::Dollar | Expr::Undefined => {}
        Expr::Path { .. } | Expr::GenericFn { .. } | Expr::IncDec { .. } | Expr::MutRef(_) => {}
        // Its variables are its own, and those from outside can only be read here.
        Expr::Lambda(_) => {}
        Expr::Own(x) | Expr::MutOf(x) | Expr::Try(x) | Expr::Deref(x) | Expr::Unary(_, x) => all(&[x]),
        Expr::Legacy { inner: x, .. } | Expr::Cast { inner: x, .. } | Expr::PtrCast { inner: x, .. } | Expr::AddrOf { inner: x, .. } | Expr::DerefIncDec { target: x, .. } | Expr::Field { base: x, .. } => all(&[x]),
        Expr::Binary(a, _, b) | Expr::Index { base: a, index: b } => all(&[a, b]),
        Expr::Ternary(a, b, c) | Expr::Slice { base: a, lo: b, hi: c, .. } => all(&[a, b, c]),
        Expr::Tuple(xs) | Expr::Array(xs) => all(&xs.iter().collect::<Vec<_>>()),
        Expr::Call(x, xs) | Expr::MethodCall { recv: x, args: xs, .. } | Expr::ArrayRepeat { value: x, counts: xs } => {
            all(&[x]);
            all(&xs.iter().collect::<Vec<_>>());
        }
        Expr::StructLit { fields, .. } | Expr::Variant { args: VariantArgs::Named(fields), .. } => all(&fields.iter().map(|f| &f.1).collect::<Vec<_>>()),
        Expr::Variant { args: VariantArgs::Tuple(xs, _), .. } => all(&xs.iter().collect::<Vec<_>>()),
        Expr::Variant { args: VariantArgs::None, .. } => {}
    }
}

impl Checker {
    /// Checks the conditions of `f` (its body, see [`conditions`]) with the parameters
    /// and, in `ens`, with `result`; all of them can only be read.
    pub(super) fn run_contracts(&mut self, f: &Func, this: Option<(Mode, Type, Span)>, params: Vec<Ty>, ret: Ty) {
        let [(Stmt::Block(req), _), (Stmt::Block(ens), at)] = &f.body[..] else { return };
        if req.is_empty() && ens.is_empty() {
            return;
        }
        self.live.clear();
        live_block(&f.body, Live::new(), &mut self.live, None);
        self.enter_globals();
        self.enter_captures();
        self.pack_vars.clear();
        self.const_param_vars.clear();
        self.in_contract = true;
        let first = self.errors.len();
        if let Some((_, t, span)) = this {
            self.declare_read(&("this".to_string(), span), receiver_ty(Mode::Read, t));
        }
        for (p, ty) in f.params.iter().zip(params) {
            let ty = self.param_ty(Mode::Read, ty, &p.ty.1);
            let id = self.declare_read(&p.name, ty);
            if p.pack {
                self.pack_vars.insert(id);
            }
            if p.const_span.is_some() {
                self.const_param_vars.insert(id);
            }
        }
        self.check_block(req);
        self.scopes.push(HashMap::new());
        let mut used = Live::new();
        for (s, _) in ens {
            if let Stmt::If { cond, .. } = s {
                expr_uses(&cond.0, &mut used);
            }
        }
        if used.contains(RESULT) {
            let name = (RESULT.to_string(), at.clone());
            if let Some(p) = f.params.iter().find(|p| p.name.0 == RESULT) {
                self.err(at, "`result` in `ens` is the returned value, but a parameter has the same name")
                    .note(p.name.1.clone(), "this parameter")
                    .help("give the parameter another name");
            } else if ret.base == Type::Void {
                self.err(at, "the function returns nothing, so `ens` has no `result`");
                self.declare_read(&name, Ty::unknown());
            } else {
                let ty = self.param_ty(Mode::Read, ret, &f.ret.1);
                self.declare_read(&name, ty);
                if crate::defs::enabled() {
                    crate::defs::record_type(&f.ret.1, ty.to_string());
                }
            }
        }
        self.check_block(ens);
        self.leave_scope();
        self.in_contract = false;
        // The parameter may well be `mut`; only the contract cannot change it.
        for d in self.errors[first..].iter_mut().filter(|d| d.msg.contains("is a read-only parameter")) {
            d.msg = d.msg.replace("is a read-only parameter", "can only be read in a contract");
            d.help("a condition only reads: it says what holds, it does not do anything");
        }
    }

    /// A variable like a parameter `T x`.
    fn declare_read(&mut self, name: &Spanned<String>, ty: Ty) -> usize {
        let id = self.declare(name, ty, false);
        self.vars[id].param = Some(Mode::Read);
        id
    }
}
