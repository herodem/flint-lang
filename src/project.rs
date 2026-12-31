//! `flint.toml` – the project file next to the main file:
//!
//! ```toml
//! [project]
//! name = "game"          # name of the executable (default: the main file's name)
//! main = "main.fl"       # the main file (default: main.fl)
//!
//! [c]                    # C libraries (see SPEC 18.2, 18.3)
//! include = ["C:/sqlite"]          # folders for `use c "file.h"` (-I)
//! defines = ["SQLITE_THREADSAFE=0"] # -D for the headers
//! link = ["sqlite3.lib", "lib/util.c"] # files to link (--link)
//! libs = ["m"]                     # libraries by name (-l)
//! libDirs = ["C:/sqlite/lib"]      # where `libs` are looked for (-L)
//!
//! [windows]
//! console = false        # `flint build` makes a program without a console window
//! icon = "game.ico"      # the icon of the program
//! ```
//!
//! Paths are relative to the folder of `flint.toml`. Only this small part of
//! TOML is read: `[section]`, `key = "text"`, `key = ["a", "b"]` (also over
//! several lines), `true`/`false`, numbers and `#` comments.

use crate::tables::HashMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "flint.toml";

#[derive(Default, Debug)]
pub struct Config {
    /// The folder of `flint.toml`.
    pub dir: PathBuf,
    pub name: Option<String>,
    pub main: PathBuf,
    pub include: Vec<PathBuf>,
    pub defines: Vec<String>,
    pub link: Vec<PathBuf>,
    pub libs: Vec<String>,
    pub lib_dirs: Vec<PathBuf>,
    /// `[target] triple = "riscv32imc-unknown-none-elf"` – what `flint build` compiles for.
    pub triple: Option<String>,
    /// `[target] linkerScript = "esp32c3.ld"` – where code and data go on the chip.
    pub linker_script: Option<PathBuf>,
    /// `[target] flags = ["-march=rv32imc"]` – more clang options (CPU, ABI) for compiling and linking.
    pub target_flags: Vec<String>,
    /// `[windows] console = false` – a Windows program that opens no console window.
    pub no_console: bool,
    /// `[windows] icon = "game.ico"` – the icon of a Windows program.
    pub icon: Option<PathBuf>,
    /// `[modules] board = "boards/esp32.fl"` – module names that stand for files.
    pub modules: Vec<(String, PathBuf)>,
}

impl Config {
    /// The project of a file or folder: the nearest `flint.toml` in it or above it.
    pub fn find(start: &Path) -> Result<Option<Config>, String> {
        let start = if start.as_os_str().is_empty() { Path::new(".") } else { start };
        let start = std::fs::canonicalize(start).map(plain_path).unwrap_or_else(|_| start.to_path_buf());
        let mut dir = if start.is_dir() { Some(start.as_path()) } else { start.parent() };
        while let Some(d) = dir {
            let f = d.join(FILE);
            if f.is_file() {
                let text = std::fs::read_to_string(&f).map_err(|e| format!("cannot read `{}`: {e}", f.display()))?;
                return Config::parse(&text, d).map(Some).map_err(|e| format!("{}: {e}", f.display()));
            }
            dir = d.parent();
        }
        Ok(None)
    }

    pub fn parse(text: &str, dir: &Path) -> Result<Config, String> {
        let values = parse_toml(text)?;
        let mut c = Config { dir: dir.to_path_buf(), main: dir.join("main.fl"), ..Default::default() };
        let path = |p: &str| {
            let p = Path::new(p);
            if p.is_absolute() { p.to_path_buf() } else { dir.join(p) }
        };
        for ((section, key), (line, v)) in &values {
            let at = |msg: String| format!("line {line}: {msg}");
            let text = || match v {
                Value::Text(s) => Ok(s.clone()),
                _ => Err(at(format!("`{key}` must be a text in quotes, e.g. {key} = \"...\""))),
            };
            let list = || match v {
                Value::List(l) => Ok(l.clone()),
                Value::Text(s) => Ok(vec![s.clone()]),
                _ => Err(at(format!("`{key}` must be a list of texts, e.g. {key} = [\"a\", \"b\"]"))),
            };
            match (section.as_str(), key.as_str()) {
                ("project", "name") => c.name = Some(text()?),
                ("project", "main") => c.main = path(&text()?),
                ("c", "include") => c.include = list()?.iter().map(|p| path(p)).collect(),
                ("c", "defines") => c.defines = list()?,
                ("c", "link") => c.link = list()?.iter().map(|p| path(p)).collect(),
                ("c", "libs") => c.libs = list()?,
                ("c", "libDirs") => c.lib_dirs = list()?.iter().map(|p| path(p)).collect(),
                ("target", "triple") => c.triple = Some(text()?),
                ("target", "linkerScript") => c.linker_script = Some(path(&text()?)),
                ("target", "flags") => c.target_flags = list()?,
                ("windows", "console") => match v {
                    Value::Bool(b) => c.no_console = !b,
                    _ => return Err(at(format!("`{key}` must be `true` or `false`"))),
                },
                ("windows", "icon") => c.icon = Some(path(&text()?)),
                ("modules", name) => {
                    if name == "std" || !name.chars().all(|ch| ch.is_alphanumeric() || ch == '_') || name.starts_with(|ch: char| ch.is_ascii_digit()) {
                        return Err(at(format!("`{name}` cannot be a module name")));
                    }
                    c.modules.push((name.to_string(), path(&text()?)));
                }
                ("project" | "c" | "target" | "windows", _) => {
                    let known = match section.as_str() {
                        "project" => "name, main",
                        "c" => "include, defines, link, libs, libDirs",
                        "windows" => "console, icon",
                        _ => "triple, linkerScript, flags",
                    };
                    return Err(at(format!("unknown key `{key}` in [{section}] (known: {known})")));
                }
                _ => return Err(at(format!("unknown section [{section}] (known: [project], [c], [target], [windows], [modules])"))),
            }
        }
        Ok(c)
    }

    /// clang flags for the C headers (`use c`).
    pub fn c_flags(&self) -> Vec<String> {
        self.include.iter().map(|d| format!("-I{}", d.display())).chain(self.defines.iter().map(|d| format!("-D{d}"))).collect()
    }

    /// Linker inputs (`-L`, files, `-l`), as `--link`, `-L`, `-l` give them.
    pub fn link_args(&self) -> Vec<String> {
        self.lib_dirs
            .iter()
            .map(|d| format!("-L{}", d.display()))
            .chain(self.link.iter().map(|f| f.display().to_string()))
            .chain(self.libs.iter().map(|l| format!("-l{l}")))
            .collect()
    }
}

#[derive(Clone, Debug)]
enum Value {
    Text(String),
    List(Vec<String>),
    Bool(bool),
    Other,
}

/// `(section, key)` → (line, value).
fn parse_toml(text: &str) -> Result<HashMap<(String, String), (usize, Value)>, String> {
    let mut out = HashMap::default();
    let mut section = String::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let n = i + 1;
        let line = strip_comment(lines[i]).trim().to_string();
        i += 1;
        if line.is_empty() {
            continue;
        }
        if let Some(s) = line.strip_prefix('[') {
            let Some(s) = s.strip_suffix(']') else { return Err(format!("line {n}: a section is written `[name]`")) };
            section = s.trim().to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {n}: expected `key = value`"));
        };
        let key = key.trim().trim_matches('"').to_string();
        let mut value = value.trim().to_string();
        // A list may go on over several lines until its `]`.
        if value.starts_with('[') {
            while !list_closed(&value) && i < lines.len() {
                value.push(' ');
                value.push_str(strip_comment(lines[i]).trim());
                i += 1;
            }
        }
        let v = parse_value(&value).ok_or_else(|| format!("line {n}: cannot read the value of `{key}` (texts are written in quotes: \"...\")"))?;
        if section.is_empty() {
            return Err(format!("line {n}: `{key}` must be inside a section such as [project]"));
        }
        if out.insert((section.clone(), key.clone()), (n, v)).is_some() {
            return Err(format!("line {n}: `{key}` is given twice in [{section}]"));
        }
    }
    Ok(out)
}

fn strip_comment(line: &str) -> &str {
    let mut in_text = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_text = !in_text,
            '#' if !in_text => return &line[..i],
            _ => {}
        }
    }
    line
}

fn list_closed(v: &str) -> bool {
    let mut in_text = false;
    for c in v.chars() {
        match c {
            '"' => in_text = !in_text,
            ']' if !in_text => return true,
            _ => {}
        }
    }
    false
}

fn parse_text(v: &str) -> Option<String> {
    if let Some(s) = v.strip_prefix('\'') {
        return s.strip_suffix('\'').map(String::from); // a literal string: no escapes
    }
    let s = v.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn parse_value(v: &str) -> Option<Value> {
    if v.starts_with('"') || v.starts_with('\'') {
        return parse_text(v).map(Value::Text);
    }
    if let Some(inner) = v.strip_prefix('[') {
        let inner = inner.trim_end().strip_suffix(']')?;
        let mut items = Vec::new();
        let mut cur = String::new();
        let mut in_text = false;
        for c in inner.chars() {
            match c {
                '"' | '\'' => {
                    in_text = !in_text;
                    cur.push(c);
                }
                ',' if !in_text => {
                    if !cur.trim().is_empty() {
                        items.push(parse_text(cur.trim())?);
                    }
                    cur.clear();
                }
                _ => cur.push(c),
            }
        }
        if !cur.trim().is_empty() {
            items.push(parse_text(cur.trim())?);
        }
        return Some(Value::List(items));
    }
    if let Ok(b) = v.parse::<bool>() {
        return Some(Value::Bool(b));
    }
    v.parse::<f64>().is_ok().then_some(Value::Other)
}

/// A path from `canonicalize` without the Windows `\\?\` prefix (like the
/// `dunce` crate): clang and other tools cannot follow `..` from such paths.
pub fn plain_path(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p,
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;
    #[test]
    fn verbatim_prefix_is_removed() {
        assert_eq!(plain_path(PathBuf::from(r"\\?\C:\Temp\x")), PathBuf::from(r"C:\Temp\x"));
        assert_eq!(plain_path(PathBuf::from(r"\\?\UNC\srv\share")), PathBuf::from(r"\\srv\share"));
        assert_eq!(plain_path(PathBuf::from("/tmp/x")), PathBuf::from("/tmp/x"));
    }
}
