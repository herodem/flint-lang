//! `cfg(targetOs = "windows")` – a `bool` known while compiling: what the program is
//! compiled for (Rust's `cfg!(...)`). The answer comes from the target of the build,
//! not from the computer the compiler runs on. The loader puts `true` or `false` in
//! its place, like the content of a file for `includeStr`, so it can stand anywhere
//! a literal can, also in the value of a `const`.

use crate::error::Diag;
use crate::lexer::Token;
use crate::ast::Span;

/// The triple the program is compiled for, `None` for this computer.
pub static TRIPLE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// What is compiled for, in the words of Rust.
#[derive(Clone, PartialEq)]
struct Target {
    os: &'static str,
    arch: String,
    bits: u32,
}

/// What the conditions are answered for.
#[derive(Clone, PartialEq)]
pub struct Setting {
    target: Target,
    test: bool,
}

/// A setting that is not the one of the build: editors look at code that is left out now.
pub static ASSUMED: std::sync::Mutex<Option<Setting>> = std::sync::Mutex::new(None);

/// Whether some condition asked for `test`: then the program with its tests is another one.
pub static ASKED_TEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Setting {
    /// `test`: whether the tests of the file are part of the program.
    pub fn current(test: bool) -> Setting {
        match ASSUMED.lock().ok().and_then(|a| a.clone()) {
            Some(a) => Setting { test: a.test && test, ..a },
            None => Setting { target: Target::current(), test },
        }
    }

    pub fn test(&self) -> bool {
        self.test
    }

    fn holds(&self, conditions: &[Vec<(Token, Span)>]) -> bool {
        conditions.iter().all(|c| {
            let mut errors = Vec::new();
            c.len() > 1 && answer(c, 0, self, &mut errors, &mut Vec::new()).0 && errors.is_empty()
        })
    }

    /// The setting closest to this one in which all the conditions hold.
    pub fn with(&self, conditions: &[Vec<(Token, Span)>]) -> Option<Setting> {
        let t = &self.target;
        let first = |mine: &str, all: &[&'static str]| -> Vec<&'static str> {
            let common = ["windows", "linux", "macos", "none"];
            let rest = all.iter().filter(|x| **x != mine);
            let (a, b): (Vec<&str>, Vec<&str>) = rest.partition(|x| common.contains(x));
            all.iter().filter(|x| **x == mine).copied().chain(a).chain(b).collect()
        };
        for os in first(t.os, OS) {
            for arch in first(&t.arch, ARCH) {
                for bits in [t.bits, 96 - t.bits.clamp(32, 64), 16] {
                    for test in [self.test, !self.test] {
                        let s = Setting { target: Target { os, arch: arch.to_string(), bits }, test };
                        if s.holds(conditions) {
                            return Some(s);
                        }
                    }
                }
            }
        }
        None
    }
}

impl Target {
    fn current() -> Target {
        match TRIPLE.lock().ok().and_then(|t| t.clone()) {
            Some(t) => Target { os: os_of(&t), arch: arch_of(&t), bits: pointer_bits(Some(&t)) },
            None => Target { os: std::env::consts::OS, arch: std::env::consts::ARCH.to_string(), bits: pointer_bits(None) },
        }
    }

    fn families(&self) -> &'static [&'static str] {
        match self.os {
            "windows" => &["windows"],
            "emscripten" => &["unix", "wasm"],
            "wasi" => &["wasm"],
            "unknown" if self.arch.starts_with("wasm") => &["wasm"],
            "none" | "uefi" | "unknown" => &[],
            _ => &["unix"],
        }
    }
}

/// The system in a target triple (`aarch64-unknown-linux-gnu`): the word in it, and Rust's name.
fn os_of(triple: &str) -> &'static str {
    const NAMES: [(&str, &str); 20] = [
        ("windows", "windows"),
        ("mingw", "windows"),
        ("android", "android"),
        ("linux", "linux"),
        ("darwin", "macos"),
        ("macos", "macos"),
        ("ios", "ios"),
        ("tvos", "tvos"),
        ("watchos", "watchos"),
        ("freebsd", "freebsd"),
        ("netbsd", "netbsd"),
        ("openbsd", "openbsd"),
        ("dragonfly", "dragonfly"),
        ("solaris", "solaris"),
        ("illumos", "illumos"),
        ("espidf", "espidf"),
        ("emscripten", "emscripten"),
        ("wasi", "wasi"),
        ("uefi", "uefi"),
        ("none", "none"),
    ];
    // (the first part is the processor)
    let rest = triple.split_once('-').map_or("", |x| x.1);
    // `linux-android` has both words: `android` stands first in the list.
    NAMES.iter().find(|(word, _)| rest.split('-').any(|p| p.starts_with(word))).map_or("unknown", |x| x.1)
}

fn arch_of(triple: &str) -> String {
    let arch = triple.split('-').next().unwrap_or(triple);
    let known = [("arm64", "aarch64"), ("arm", "arm"), ("thumb", "arm"), ("riscv32", "riscv32"), ("riscv64", "riscv64"), ("amd64", "x86_64")];
    if arch.len() == 4 && arch.starts_with('i') && arch.ends_with("86") {
        return "x86".to_string();
    }
    known.iter().find(|(word, _)| arch.starts_with(word)).map_or(arch, |x| x.1).to_string()
}

/// How the target places the types that not every one places the same way (sizes and
/// alignments in bytes): the data layout of LLVM.
#[derive(Clone, Copy)]
pub struct Layout {
    pub ptr: u64,
    pub i64_align: u64,
    pub f64_align: u64,
    pub i128_align: u64,
}

impl Layout {
    pub fn of(triple: Option<&str>) -> Layout {
        let (os, arch) = match triple {
            Some(t) => (os_of(t), arch_of(t)),
            None => (std::env::consts::OS, std::env::consts::ARCH.to_string()),
        };
        // 32-bit x86 outside Windows is the only one that puts 8-byte numbers at multiples of 4.
        let eight = if arch == "x86" && os != "windows" { 4 } else { 8 };
        let small = pointer_bits(triple) == 32;
        Layout { ptr: pointer_bits(triple) as u64 / 8, i64_align: eight, f64_align: eight, i128_align: if small && arch != "x86" { 8 } else { 16 } }
    }

    /// Of what the program is compiled for.
    pub fn current() -> Layout {
        Layout::of(TRIPLE.lock().ok().and_then(|t| t.clone()).as_deref())
    }
}

/// The size of a pointer in bits.
pub fn pointer_bits(triple: Option<&str>) -> u32 {
    let Some(t) = triple else { return if cfg!(target_pointer_width = "32") { 32 } else { 64 } };
    let arch = t.split('-').next().unwrap_or(t);
    let small = ["riscv32", "xtensa", "arm", "thumb", "i386", "i486", "i586", "i686", "wasm32", "mips"];
    if small.iter().any(|a| arch.starts_with(a)) && !arch.starts_with("arm64") && !arch.starts_with("mips64") { 32 } else { 64 }
}

const OS: &[&str] = &[
    "aix", "android", "cygwin", "dragonfly", "emscripten", "espidf", "freebsd", "fuchsia", "haiku", "hermit", "horizon", "hurd", "illumos", "ios", "linux", "macos", "netbsd",
    "none", "nto", "openbsd", "redox", "solaris", "tvos", "uefi", "unknown", "visionos", "vxworks", "wasi", "watchos", "windows",
];
const ARCH: &[&str] = &[
    "aarch64", "arm", "hexagon", "loongarch64", "mips", "mips64", "powerpc", "powerpc64", "riscv32", "riscv64", "s390x", "sparc", "sparc64", "wasm32", "wasm64", "x86", "x86_64",
    "xtensa",
];
const FAMILY: &[&str] = &["unix", "wasm", "windows"];
const BITS: &[&str] = &["16", "32", "64"];

const EXAMPLE: &str = "`cfg(targetOs = \"windows\")`";
pub const NAMES: &str = "it knows `targetOs`, `targetFamily`, `targetArch`, `targetPointerWidth` (`name = \"value\"`), `windows`, `unix`, `test`, `true`, `false`, `all(...)`, `any(...)` and `not(...)`";

/// Whether `cfg` at `tokens[k]` is this question, and not the name of a field, a method
/// or a variable (`x.cfg(1)`, `cfg["port"]`).
pub fn is_cfg(tokens: &[(Token, Span)], k: usize) -> bool {
    matches!(&tokens[k].0, Token::Ident(n) if n == "cfg")
        && matches!(tokens.get(k + 1), Some((Token::LParen, _)))
        && !(k > 0 && matches!(tokens[k - 1].0, Token::Dot | Token::ColonColon | Token::Arrow))
}

/// The answer of `cfg(...)` at `tokens[k]`, and the token after its `)`.
pub fn answer(tokens: &[(Token, Span)], k: usize, setting: &Setting, errors: &mut Vec<Diag>, warnings: &mut Vec<Diag>) -> (bool, usize) {
    if k > 0 && tokens[k - 1].0 == Token::Fn {
        let mut d = Diag::new(tokens[k].1.clone(), "a function cannot be named `cfg`");
        d.help(format!("`cfg(...)` asks what the program is compiled for: {EXAMPLE}"));
        errors.push(d);
        // (the name stays, so the rest is read as a function)
        return (false, k);
    }
    let mut p = Reader { tokens, at: k + 2, end: k + 1, setting, warnings };
    let r = p.condition().and_then(|v| {
        p.take(&Token::Comma);
        if p.take(&Token::RParen) { Ok(v) } else { Err(p.wrong("one condition")) }
    });
    match r {
        Ok(v) => (v, p.at),
        Err(d) => {
            errors.push(d);
            // Past the `)` that belongs to the `(`.
            let mut depth = 0;
            let close = (k + 1..tokens.len()).find(|&j| {
                match tokens[j].0 {
                    Token::LParen => depth += 1,
                    Token::RParen => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            (false, close.map_or(k + 2, |c| c + 1))
        }
    }
}

struct Reader<'a> {
    tokens: &'a [(Token, Span)],
    at: usize,
    /// The last token that was read.
    end: usize,
    setting: &'a Setting,
    warnings: &'a mut Vec<Diag>,
}

impl Reader<'_> {
    fn take(&mut self, t: &Token) -> bool {
        let yes = self.tokens.get(self.at).is_some_and(|x| x.0 == *t);
        if yes {
            self.end = self.at;
            self.at += 1;
        }
        yes
    }

    fn wrong(&self, wanted: &str) -> Diag {
        let span = self.tokens.get(self.at).unwrap_or(&self.tokens[self.end]).1.clone();
        let mut d = Diag::new(span, format!("`cfg` needs {wanted}: {EXAMPLE}"));
        d.help(NAMES);
        d
    }

    fn condition(&mut self) -> Result<bool, Diag> {
        for (word, value) in [(Token::True, true), (Token::False, false)] {
            if self.take(&word) {
                return Ok(value);
            }
        }
        let Some((Token::Ident(name), span)) = self.tokens.get(self.at).cloned() else { return Err(self.wrong("a condition")) };
        self.end = self.at;
        self.at += 1;
        match name.as_str() {
            "test" => {
                ASKED_TEST.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(self.setting.test)
            }
            "windows" | "unix" => Ok(self.setting.target.families().contains(&name.as_str())),
            "all" | "any" | "not" => {
                if !self.take(&Token::LParen) {
                    return Err(self.wrong(&format!("conditions in parentheses after `{name}`")));
                }
                let mut items = Vec::new();
                while !self.take(&Token::RParen) {
                    if !items.is_empty() && !self.take(&Token::Comma) {
                        return Err(self.wrong("`,` between conditions"));
                    }
                    if self.take(&Token::RParen) {
                        break;
                    }
                    items.push(self.condition()?);
                }
                match (name.as_str(), items.as_slice()) {
                    ("all", x) => Ok(x.iter().all(|v| *v)),
                    ("any", x) => Ok(x.iter().any(|v| *v)),
                    (_, [x]) => Ok(!x),
                    _ => Err(Diag::new(span, "`not` in `cfg` needs one condition")),
                }
            }
            "targetOs" | "targetFamily" | "targetArch" | "targetPointerWidth" => {
                if !self.take(&Token::Eq) {
                    return Err(self.wrong(&format!("`= \"...\"` after `{name}`")));
                }
                let Some((Token::Str(value), at)) = self.tokens.get(self.at).cloned() else { return Err(self.wrong("a text in quotes")) };
                self.end = self.at;
                self.at += 1;
                let (known, yes) = match name.as_str() {
                    "targetOs" => (OS, self.setting.target.os == value),
                    "targetFamily" => (FAMILY, self.setting.target.families().contains(&value.as_str())),
                    "targetArch" => (ARCH, self.setting.target.arch == value),
                    _ => (BITS, self.setting.target.bits.to_string() == value),
                };
                // Rust warns too: such a condition is never true.
                if !yes && !known.contains(&value.as_str()) {
                    let mut d = Diag::new(at, format!("`{name}` is never `\"{value}\"`"));
                    d.label("this value is not known, so the condition is `false`");
                    d.help(format!("known values: {}", known.join(", ")));
                    self.warnings.push(d);
                }
                Ok(yes)
            }
            _ => {
                let mut d = Diag::new(span, format!("`cfg` does not know `{name}`"));
                d.help(NAMES);
                Err(d)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triples() {
        let of = |t: &str| (os_of(t), arch_of(t), pointer_bits(Some(t)));
        assert_eq!(of("x86_64-pc-windows-msvc"), ("windows", "x86_64".into(), 64));
        assert_eq!(of("aarch64-linux-gnu"), ("linux", "aarch64".into(), 64));
        assert_eq!(of("armv7-linux-androideabi"), ("android", "arm".into(), 32));
        assert_eq!(of("arm64-apple-macosx14.0"), ("macos", "aarch64".into(), 64));
        assert_eq!(of("i686-w64-mingw32"), ("windows", "x86".into(), 32));
        assert_eq!(of("riscv32imc-unknown-none-elf"), ("none", "riscv32".into(), 32));
        assert_eq!(of("wasm32-unknown-unknown"), ("unknown", "wasm32".into(), 32));
    }
}
