//! Lambdas that keep only a part of a variable (`p.score` of `p`), like Rust 2021. The
//! checker says which part every use of the variable belongs to (`Info::capture_uses`);
//! here that part becomes a variable of its own in the body of the lambda, named
//! `p.score`, so the interpreter and the native compiler have nothing more to know. The call of a
//! function in a field (`button.onClick()`) becomes a call of that field here too.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::checker::{field_of, Info};

/// The program with the parts put in.
pub fn split(mut program: Program, info: &mut Info) -> Program {
    if info.capture_uses.is_empty() && info.field_calls.is_empty() {
        return program;
    }
    let mut s = Split { uses: &info.capture_uses, field_calls: &info.field_calls, written: Vec::new() };
    for f in &mut program.funcs {
        s.block(&mut f.checks);
        s.block(&mut f.body);
    }
    for im in &mut program.impls {
        for m in &mut im.methods {
            s.block(&mut m.func.checks);
            s.block(&mut m.func.body);
        }
    }
    for t in &mut program.traits {
        for m in &mut t.methods {
            s.block(&mut m.func.body);
        }
    }
    let written = s.written;
    // `p.score = 1;` is `x = 1;` now, which writes to where the borrow points.
    info.write_through.extend(written);
    program
}

struct Split<'a> {
    uses: &'a HashMap<(usize, usize), Vec<String>>,
    field_calls: &'a HashSet<(usize, usize)>,
    /// Places that became a variable.
    written: Vec<(usize, usize)>,
}

fn root(e: &Spanned<Expr>) -> Option<&Span> {
    match &e.0 {
        Expr::Var(_) => Some(&e.1),
        Expr::Field { base: x, .. } | Expr::Index { base: x, .. } | Expr::Deref(x) => root(x),
        _ => None,
    }
}

/// How many steps of `part` the place `e` has; `None`: it does not start with a variable.
fn taken(e: &Spanned<Expr>, part: &[String]) -> Option<usize> {
    // (`r.x` through a borrow is written also without `*`)
    let skip = |n: usize| if part.get(n).is_some_and(|s| s == "*") { n + 1 } else { n };
    match &e.0 {
        Expr::Var(_) => Some(0),
        Expr::Field { base, field } => {
            let n = skip(taken(base, part)?);
            (part.get(n) == Some(&field.0)).then_some(n + 1)
        }
        Expr::Deref(x) => {
            let n = taken(x, part)?;
            (part.get(n).is_some_and(|s| s == "*")).then_some(n + 1)
        }
        _ => None,
    }
}

impl Split<'_> {
    fn part(&self, at: &Span) -> Option<&Vec<String>> {
        self.uses.get(&(at.start, at.end))
    }

    fn block(&mut self, b: &mut Block) {
        b.iter_mut().for_each(|s| self.stmt(&mut s.0));
    }

    fn place(&mut self, p: &mut Place) {
        if let Some(part) = self.part(&p.root.1) {
            let fields = part.iter().filter(|s| *s != "*").count();
            p.root.0 = format!("{}.{}", p.root.0, part.join("."));
            p.path.drain(..fields);
            if p.path.is_empty() {
                self.written.push((p.root.1.start, p.root.1.end));
            }
        }
        for seg in &mut p.path {
            if let Seg::Index(i, _) = seg {
                self.expr(i);
            }
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { value: e, .. } | Stmt::Const { value: e, .. } | Stmt::LetTuple { value: e, .. } | Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => self.expr(e),
            Stmt::Match { value, arms } => {
                self.expr(value);
                arms.iter_mut().for_each(|a| self.block(&mut a.body));
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    if let Some(p) = &mut o.place {
                        self.place(p);
                    }
                    self.expr(&mut o.value);
                }
            }
            Stmt::Assign { target, value } => {
                self.place(target);
                self.expr(value);
            }
            Stmt::If { cond, then_block, else_block } => {
                self.expr(cond);
                self.block(then_block);
                if let Some(b) = else_block {
                    self.block(b);
                }
            }
            Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { init, cond, step, body } => {
                self.block(init);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.block(step);
                self.block(body);
            }
            Stmt::Foreach { iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => self.expr(e),
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                }
                self.block(body);
            }
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
            Stmt::Uninit { .. } | Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }

    fn expr(&mut self, e: &mut Spanned<Expr>) {
        if let Some(part) = root(e).and_then(|at| self.part(at)) {
            if taken(e, part) == Some(part.len()) {
                let part = part.join(".");
                let mut var = &*e;
                while let Expr::Field { base: x, .. } | Expr::Deref(x) = &var.0 {
                    var = x;
                }
                let Expr::Var(name) = &var.0 else { unreachable!("a place starts with a variable") };
                e.0 = Expr::Var(format!("{name}.{part}"));
                return;
            }
        }
        if let Expr::MethodCall { recv, method, args, path: false, .. } = &mut e.0 {
            // `button.onClick()` with a field `onClick` is `(button.onClick)()`.
            if self.field_calls.contains(&(method.1.start, method.1.end)) {
                e.0 = Expr::Call(Box::new(field_of(recv, method)), std::mem::take(args));
            }
        }
        match &mut e.0 {
            Expr::Spread(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Var(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Path { .. } | Expr::GenericFn { .. } => {}
            Expr::Own(i)
            | Expr::MutOf(i)
            | Expr::Unary(_, i)
            | Expr::Cast { inner: i, .. }
            | Expr::Try(i)
            | Expr::AddrOf { inner: i, .. }
            | Expr::Deref(i)
            | Expr::PtrCast { inner: i, .. }
            | Expr::DerefIncDec { target: i, .. }
            | Expr::Legacy { inner: i, .. }
            | Expr::Field { base: i, .. } => self.expr(i),
            Expr::MutRef(p) | Expr::IncDec { place: p, .. } => self.place(p),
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
                arms.iter_mut().for_each(|a| self.block(&mut a.body));
            }
            Expr::Tuple(items) | Expr::Array(items) => items.iter_mut().for_each(|i| self.expr(i)),
            Expr::Call(f, args) => {
                self.expr(f);
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Lambda(f) => self.block(&mut f.body),
            Expr::ArrayRepeat { value, counts } => {
                self.expr(value);
                counts.iter_mut().for_each(|c| self.expr(c));
            }
            Expr::StructLit { fields, .. } => fields.iter_mut().for_each(|(_, v)| self.expr(v)),
            Expr::MethodCall { recv, args, .. } => {
                self.expr(recv);
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Variant { args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(a, _) => a.iter_mut().for_each(|x| self.expr(x)),
                VariantArgs::Named(fs) => fs.iter_mut().for_each(|(_, v)| self.expr(v)),
            },
        }
    }
}
