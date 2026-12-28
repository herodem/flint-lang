//! Panics in native programs. A panic leaves the running functions one by one, up to
//! the place that catches it (`flint_catch` in the runtime), and each of them cleans up
//! what it owns, like in Rust.
//!
//! Every value a function may have to clean up has an `i1` in the function's frame that
//! says whether it is there now (`Gen::flag_alloca`). So one piece of code for the whole
//! function is enough: a call that may panic is an `invoke` that goes to `%unwind`, which
//! cleans up everything whose flag is set, newest first.

use super::*;

/// How the code of the target leaves functions after a panic.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Unwind {
    /// Not at all (`#![noStd]`, WebAssembly): a panic ends the program.
    None,
    /// `cleanuppad` with the frame handler of the Microsoft C++ runtime.
    Msvc,
    /// `landingpad` with this personality function of the C compiler (Linux, macOS, MinGW).
    Itanium(&'static str),
}

/// Something to clean up when a panic leaves the function.
#[derive(Clone)]
pub(super) enum Cleanup {
    Var(Var),
    /// Its address (or, with `true`, the slot that holds its address), type and flag.
    Value(String, bool, Ty, String),
}

/// Runtime functions that panic.
const PANICS: [&str; 6] = ["@flint_panic(", "@flint_panic_text(", "@flint_panic_index(", "@flint_panic_slice(", "@flint_runtime_error(", "@flint_text_slice("];

/// Whether a declared function never panics: C functions and the rest of the runtime.
pub(super) fn never_unwinds(decl: &str) -> bool {
    decl.starts_with("declare ") && !decl.contains("@\"fl.") && !decl.contains("@llvm.") && !PANICS.iter().any(|p| decl.contains(p))
}

impl Options {
    pub(super) fn unwind(&self) -> Unwind {
        let from_flags = || self.target_flags.iter().find_map(|f| f.strip_prefix("--target="));
        let (windows, gnu, wasm) = match self.target.as_deref().or_else(from_flags) {
            Some(t) => (t.contains("windows"), t.contains("gnu"), t.starts_with("wasm")),
            None => (cfg!(windows), cfg!(target_env = "gnu"), false),
        };
        match () {
            _ if self.no_std || wasm => Unwind::None,
            _ if windows && !gnu => Unwind::Msvc,
            _ if windows => Unwind::Itanium("__gcc_personality_seh0"),
            _ => Unwind::Itanium("__gcc_personality_v0"),
        }
    }
}

impl Gen<'_> {
    /// A call (`call ...` or `%r = call ...`) that may panic.
    pub(super) fn emit_unwinding(&mut self, line: &str) {
        if self.ctx.unwind == Unwind::None {
            return self.emit(line);
        }
        if self.in_pad {
            // A second panic here ends the program, so nothing is left to clean up.
            let bundle = if self.ctx.unwind == Unwind::Msvc { " [ \"funclet\"(token %pad) ]" } else { "" };
            return self.emit(&format!("{line}{bundle}"));
        }
        let next = self.new_label("cont");
        self.emit(&format!("{} to label %{next} unwind label %unwind", line.replacen("call ", "invoke ", 1)));
        self.body.push_str(&format!("{next}:\n"));
        self.cur = next;
    }

    /// The value at `addr` is there while `flag` is set.
    pub(super) fn cleanup_at(&mut self, addr: &str, t: &Ty, flag: &str) {
        // An address computed on the way is kept in the frame, where `%unwind` finds it.
        let computed = addr.strip_prefix("%t").is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
        let at = if computed && self.ctx.unwind != Unwind::None {
            let slot = self.alloca_ptr("at");
            self.emit(&format!("store ptr {addr}, ptr {slot}"));
            slot
        } else {
            addr.to_string()
        };
        self.cleanups.push(Cleanup::Value(at, computed, t.clone(), flag.to_string()));
    }

    /// `own x` as one part of a larger value: until that is made, `x` is cleaned up like
    /// a new value of the statement.
    pub(super) fn hold(&mut self, e: &Spanned<Expr>, (v, t): &(String, Ty)) {
        let inner = match &e.0 {
            Expr::Own(inner) => inner,
            _ => e,
        };
        if self.ctx.needs_drop(t) && !self.is_temp(v) && self.info.moves.contains(&(inner.1.start, inner.1.end)) {
            self.temp(v, t);
        }
    }

    pub(super) fn sfield_types(&self, n: &str) -> Vec<Ty> {
        self.ctx.sfields(n).into_iter().map(|(_, t)| t).collect()
    }

    /// The fields of the value at `p` that must be cleaned up, each by itself: also the
    /// others when one of them panics.
    pub(super) fn fields_as_temps(&mut self, p: &str, t: &Ty, fields: &[Ty]) {
        let tl = self.ll(t);
        for (i, ft) in fields.iter().enumerate() {
            if self.ctx.needs_drop(ft) {
                let a = self.tmp();
                self.emit(&format!("{a} = getelementptr {tl}, ptr {p}, i32 0, i32 {i}"));
                self.temp(&a, ft);
            }
        }
    }

    /// Like `end_temps`, the oldest first (the fields of a struct).
    pub(super) fn end_temps_in_order(&mut self, mark: usize) {
        for (a, t, flag) in self.temps[mark..].to_vec() {
            self.if_flag(&flag, |g| g.drop_at(&a, &t));
        }
        self.temps.truncate(mark);
    }

    /// Ends the function: adds `%unwind` when something in it may panic. Gives what goes
    /// after the parameters in the header. A panic never leaves an `extern "C"` function
    /// (`c_abi`): the C code around it could not clean up, so the program ends there.
    pub(super) fn finish_unwinding(&mut self, c_abi: bool) -> String {
        if !self.body.contains(" unwind label %unwind\n") {
            return String::new();
        }
        if self.cleanups.is_empty() && !c_abi {
            // Nothing to do on the way: plain calls.
            let mut out = String::with_capacity(self.body.len());
            for line in self.body.lines() {
                match line.strip_suffix(" unwind label %unwind").and_then(|l| l.rsplit_once(" to label %")) {
                    Some((call, next)) => {
                        out.push_str(&call.replacen("invoke ", "call ", 1));
                        out.push_str(&format!("\n  br label %{next}\n"));
                    }
                    None => {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
            self.body = out;
            return String::new();
        }
        let msvc = self.ctx.unwind == Unwind::Msvc;
        self.body.push_str("unwind:\n");
        self.body.push_str(if msvc { "  %pad = cleanuppad within none []\n" } else { "  %pad = landingpad { ptr, i32 } cleanup\n" });
        self.cur = "unwind".into();
        self.terminated = false;
        self.in_pad = true;
        if c_abi {
            self.rt("declare void @flint_panic_in_c()");
            self.emit_unwinding("call void @flint_panic_in_c()");
            self.term("unreachable");
        } else {
            for c in self.cleanups.clone().iter().rev() {
                match c {
                    Cleanup::Var(v) => self.drop_var(v),
                    Cleanup::Value(at, kept, t, flag) => self.if_flag(flag, |g| {
                        let a = if *kept {
                            let a = g.tmp();
                            g.emit(&format!("{a} = load ptr, ptr {at}"));
                            a
                        } else {
                            at.clone()
                        };
                        g.drop_at(&a, t);
                    }),
                }
            }
            self.term(if msvc { "cleanupret from %pad unwind to caller" } else { "resume { ptr, i32 } %pad" });
        }
        self.in_pad = false;
        let personality = match self.ctx.unwind {
            Unwind::Itanium(name) => name,
            _ => "__CxxFrameHandler3",
        };
        self.rt(&format!("declare i32 @{personality}(...)"));
        format!(" personality ptr @{personality}")
    }
}
