//! `use c "zlib.h";` – Flint declarations made from a C header.
//!
//! The installed `clang` reads the header (`-ast-dump=json` for functions,
//! structs, enums and typedefs, `-dM -E` for `#define` constants) and this
//! file turns what Flint can use into a Flint module of `pub extern "C"`
//! declarations. The module is cached in `build/c/<name>.fl` and made again
//! only when the header (or a file it includes) changes.

use std::collections::BTreeMap;
use crate::tables::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Changes when the generated text changes, so old caches are made again.
const VERSION: &str = "flint-cimport-6";

/// Extra flags for clang from the command line (`-I DIR`, `-D NAME`).
pub static C_FLAGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A generated module: where it is cached and its text.
pub struct Generated {
    pub path: PathBuf,
    pub src: String,
}

/// Makes (or takes from the cache) the Flint module for `header`, which is
/// looked for in `dirs` and in clang's own include folders.
pub fn import(header: &str, dirs: &[PathBuf], out_dir: &Path, stem: &str) -> Result<Generated, String> {
    let clang = crate::native::find_clang();
    let mut args: Vec<String> = vec!["-x".into(), "c".into()];
    for d in dirs {
        let d = if d.as_os_str().is_empty() { Path::new(".") } else { d.as_path() };
        args.push(format!("-I{}", d.display()));
    }
    args.extend(C_FLAGS.lock().map(|f| f.clone()).unwrap_or_default());
    if let Ok(extra) = std::env::var("FLINT_CFLAGS") {
        args.extend(extra.split_whitespace().map(String::from));
    }
    let wrapper = format!("#include \"{header}\"\n");

    // The files the header includes: their sizes and times decide whether the cache is still good.
    let deps = run(&clang, &args, &["-M", "-E", "-"], &wrapper)?;
    let mut key = format!("{VERSION}|{header}|{}", args.join(" "));
    let text = deps.replace("\\\r\n", " ").replace("\\\n", " ");
    for f in text.split_once(':').map(|x| x.1).unwrap_or("").split_whitespace() {
        let meta = std::fs::metadata(f).ok();
        let time = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        let _ = write!(key, "|{f}:{}:{time}", meta.map(|m| m.len()).unwrap_or(0));
    }
    let first = format!("// flint cimport {:016x}", fnv(&key));
    let path = out_dir.join(format!("{stem}.fl"));
    if let Ok(old) = std::fs::read_to_string(&path) {
        if old.lines().next() == Some(first.as_str()) {
            return Ok(Generated { path, src: old });
        }
    }
    let json = run(&clang, &args, &["-fsyntax-only", "-Xclang", "-ast-dump=json", "-"], &wrapper)?;
    let all = run(&clang, &args, &["-E", "-dM", "-"], &wrapper)?;
    // Macros clang defines by itself (`unix`, `__x86_64__`...) are not the header's.
    let builtin: HashSet<String> = run(&clang, &args, &["-E", "-dM", "-"], "")?.lines().map(String::from).collect();
    let macros: String = all.lines().filter(|l| !builtin.contains(*l)).map(|l| format!("{l}\n")).collect();
    let ast = Json::parse(&json).ok_or("clang gave an AST that Flint cannot read")?;
    let body = generate(&ast, &macros);
    let src = format!("{first}\n// Made by Flint from the C header \"{header}\" (`use c`); changes here are lost.\n\n{body}");
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create `{}`: {e}", out_dir.display()))?;
    std::fs::write(&path, &src).map_err(|e| format!("cannot write `{}`: {e}", path.display()))?;
    Ok(Generated { path, src })
}

fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Runs clang with `input` on stdin; its output, or the first error line.
fn run(clang: &str, args: &[String], more: &[&str], input: &str) -> Result<String, String> {
    let mut child = Command::new(clang)
        .args(args)
        .args(more)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("importing a C header needs clang, which could not be started (`{clang}`: {e}); install LLVM or set FLINT_CLANG"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("clang failed: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        let line = stderr.lines().find(|l| l.contains("error")).unwrap_or(stderr.lines().next().unwrap_or("")).trim();
        let line = line.split_once("error: ").map(|x| x.1).unwrap_or(line);
        return Err(format!("clang could not read the header: {line}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---------------------------------------------------------------- JSON

enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let mut p = JsonParser { s: text.as_bytes(), i: 0 };
        p.value()
    }
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    fn flag(&self, key: &str) -> bool {
        matches!(self.get(key), Some(Json::Bool(true)))
    }
    fn items(&self, key: &str) -> &[Json] {
        match self.get(key) {
            Some(Json::Arr(a)) => a,
            _ => &[],
        }
    }
    fn qual(&self) -> Option<&str> {
        self.get("type")?.str("qualType")
    }
}

struct JsonParser<'a> {
    s: &'a [u8],
    i: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Option<Json> {
        self.ws();
        match *self.s.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut fields = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Some(Json::Obj(fields));
                    }
                    let Json::Str(k) = self.value()? else { return None };
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return None;
                    }
                    self.i += 1;
                    fields.push((k, self.value()?));
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Some(Json::Arr(items));
                    }
                    items.push(self.value()?);
                    self.ws();
                    if self.s.get(self.i) == Some(&b',') {
                        self.i += 1;
                    }
                }
            }
            b'"' => {
                self.i += 1;
                let mut out = Vec::new();
                while self.i < self.s.len() {
                    let c = self.s[self.i];
                    self.i += 1;
                    match c {
                        b'"' => return Some(Json::Str(String::from_utf8_lossy(&out).into_owned())),
                        b'\\' => {
                            let e = *self.s.get(self.i)?;
                            self.i += 1;
                            match e {
                                b'n' => out.push(b'\n'),
                                b't' => out.push(b'\t'),
                                b'r' => out.push(b'\r'),
                                b'b' => out.push(8),
                                b'f' => out.push(12),
                                b'u' => {
                                    let hex = std::str::from_utf8(self.s.get(self.i..self.i + 4)?).ok()?;
                                    self.i += 4;
                                    let c = char::from_u32(u32::from_str_radix(hex, 16).ok()?).unwrap_or('?');
                                    let mut buf = [0; 4];
                                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                                }
                                other => out.push(other),
                            }
                        }
                        _ => out.push(c),
                    }
                }
                None
            }
            b't' => {
                self.i += 4;
                Some(Json::Bool(true))
            }
            b'f' => {
                self.i += 5;
                Some(Json::Bool(false))
            }
            b'n' => {
                self.i += 4;
                Some(Json::Null)
            }
            _ => {
                let start = self.i;
                while self.i < self.s.len() && matches!(self.s[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    self.i += 1;
                }
                (self.i > start).then(|| Json::Num(String::from_utf8_lossy(&self.s[start..self.i]).into_owned()))
            }
        }
    }
}

// ---------------------------------------------------------------- C types

/// A C type as Flint sees it.
#[derive(Clone, Debug, PartialEq)]
enum CType {
    Void,
    Bool,
    Int(u32, bool),
    F32,
    F64,
    /// A struct by its Flint name.
    Struct(String),
    /// `T*`; `true` when the target is `const` (read-only in Flint).
    Ptr(Box<CType>, bool),
    Array(Box<CType>, u64),
    /// Something Flint cannot use (yet), with the reason.
    Bad(String),
}

impl CType {
    fn flint(&self) -> Option<String> {
        Some(match self {
            CType::Void => "void".into(),
            CType::Bool => "bool".into(),
            CType::Int(b, s) => format!("{}{b}", if *s { "i" } else { "u" }),
            CType::F32 => "f32".into(),
            CType::F64 => "f64".into(),
            CType::Struct(n) => n.clone(),
            // `*mut u8` (C `uint8_t*`), `*const *const u8` (C `const uint8_t* const*`).
            CType::Ptr(t, c) => {
                let q = if *c { "const" } else { "mut" };
                match &**t {
                    CType::Bad(_) | CType::Array(..) => format!("*{q} void"),
                    t => format!("*{q} {}", t.flint()?),
                }
            }
            CType::Array(t, n) => match &**t {
                CType::Ptr(..) | CType::Array(..) | CType::Bad(_) | CType::Void => return None,
                t => format!("{}[{n}]", t.flint()?),
            },
            CType::Bad(_) => return None,
        })
    }
    fn why(&self) -> String {
        match self {
            CType::Bad(r) => r.clone(),
            CType::Array(t, _) => match &**t {
                CType::Bad(r) => r.clone(),
                _ => "an array of pointers or arrays".into(),
            },
            _ => "a type Flint cannot use here".into(),
        }
    }
}

/// A C struct (or union) of the header.
struct Record {
    name: String,
    union: bool,
    complete: bool,
    /// Field name, C type text, bit field.
    fields: Vec<(String, String, bool)>,
}

struct Types<'a> {
    typedefs: &'a HashMap<String, String>,
    /// Struct tag (or typedef name of an anonymous struct) → record index.
    records: &'a HashMap<String, usize>,
    /// Flint name of each record.
    names: &'a [String],
    enums: &'a HashSet<String>,
}

impl Types<'_> {
    fn resolve(&self, text: &str, depth: u32) -> CType {
        let t = text.trim();
        if depth > 30 {
            return CType::Bad(format!("the type `{t}` is too deep"));
        }
        if t.contains("(*)") || t.contains("(^)") || t.contains("(*const)") {
            return CType::Ptr(Box::new(CType::Void), false); // a function pointer: only passed on
        }
        if t.ends_with(')') {
            return CType::Bad(format!("the function type `{t}`"));
        }
        if let Some(open) = t.rfind('[') {
            if t.ends_with(']') {
                let n = t[open + 1..t.len() - 1].trim();
                let elem = self.resolve(&t[..open], depth + 1);
                return match n.parse::<u64>() {
                    Ok(n) => CType::Array(Box::new(elem), n),
                    Err(_) => CType::Ptr(Box::new(elem), false),
                };
            }
        }
        if let Some(star) = t.rfind('*') {
            // `char *const *`: the last `*` is the outer pointer; the `const`
            // before it belongs to what it points to.
            let before = t[..star].trim_end();
            let (target, is_const) = match before.strip_suffix("const") {
                Some(b) if b.ends_with([' ', '*']) || b.is_empty() => (b.trim_end(), true),
                _ => (before, false),
            };
            let inner_const = is_const || (!target.contains('*') && target.split_whitespace().any(|w| w == "const"));
            let inner = self.resolve(target, depth + 1);
            return CType::Ptr(Box::new(inner), inner_const);
        }
        let words: Vec<&str> = t.split_whitespace().filter(|w| !matches!(*w, "const" | "volatile" | "restrict" | "__restrict" | "_Atomic")).collect();
        if words.is_empty() {
            return CType::Bad(format!("the type `{t}`"));
        }
        if let [kind @ ("struct" | "union" | "enum"), name] = words[..] {
            if kind == "enum" {
                return CType::Int(32, true);
            }
            return match self.records.get(name) {
                Some(&r) => CType::Struct(self.names[r].clone()),
                None => CType::Bad(format!("the {kind} `{name}`")),
            };
        }
        if words.len() == 1 {
            if let Some(td) = self.typedefs.get(words[0]) {
                if let Some(&r) = self.records.get(words[0]) {
                    if !td.starts_with("struct ") && !td.starts_with("union ") {
                        return self.resolve(td, depth + 1);
                    }
                    return CType::Struct(self.names[r].clone());
                }
                if self.enums.contains(words[0]) {
                    return CType::Int(32, true);
                }
                return self.resolve(td, depth + 1);
            }
        }
        builtin(&words).unwrap_or_else(|| CType::Bad(format!("the type `{t}`")))
    }
}

fn builtin(words: &[&str]) -> Option<CType> {
    let has = |w: &str| words.contains(&w);
    let longs = words.iter().filter(|w| **w == "long").count();
    let unsigned = has("unsigned");
    for w in words {
        if !matches!(*w, "unsigned" | "signed" | "int" | "long" | "short" | "char" | "float" | "double" | "void" | "_Bool" | "bool") {
            return None;
        }
    }
    Some(if has("void") {
        CType::Void
    } else if has("_Bool") || has("bool") {
        CType::Bool
    } else if has("float") {
        CType::F32
    } else if has("double") {
        if longs > 0 {
            return Some(CType::Bad("`long double`".into()));
        }
        CType::F64
    } else if has("char") {
        // Plain `char` is text: `u8`, like the bytes of a Flint string.
        CType::Int(8, has("signed") && !unsigned)
    } else if has("short") {
        CType::Int(16, !unsigned)
    } else if longs >= 2 {
        CType::Int(64, !unsigned)
    } else if longs == 1 {
        CType::Int(if cfg!(windows) { 32 } else { 64 }, !unsigned)
    } else {
        CType::Int(32, !unsigned)
    })
}

// ---------------------------------------------------------------- names

const RESERVED: &[&str] = &[
    "if", "else", "while", "for", "do", "break", "continue", "return", "mut", "true", "false", "type", "fn", "struct", "enum", "copy",
    "impl", "this", "own", "ref", "match", "try", "foreach", "in", "const", "static", "unsafe", "using", "extern", "undefined", "trait", "where",
    "use", "pub", "as", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool",
    "string", "void", "Writer", "String", "Self", "Ok", "Err", "Some", "None", "Option", "Result", "panic", "inline", "readonly",
];

fn safe(name: &str) -> String {
    if RESERVED.contains(&name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

/// A name a Flint program would use: not the `_internal` names of system headers.
fn usable(name: &str) -> bool {
    ident(name) && !name.starts_with('_')
}

fn ident(name: &str) -> bool {
    !name.is_empty() && name != "_" && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.as_bytes()[0].is_ascii_digit()
}

// ---------------------------------------------------------------- generation

/// The struct, union or enum declared inside a typedef: clang id, kind and tag.
/// clang up to 20 wraps the type in an `ElaboratedType` with `ownedTagDecl`;
/// newer clang (no `ElaboratedType`) gives the `RecordType`/`EnumType` with its `decl`.
fn typedef_tag(n: &Json) -> Option<(String, String, String)> {
    let first = n.items("inner").first()?;
    let tag = |d: &Json| Some((d.str("id")?.to_string(), d.str("kind")?.to_string(), d.str("name").unwrap_or("").to_string()));
    first.get("ownedTagDecl").and_then(tag).or_else(|| {
        let decl = first.get("decl").filter(|_| matches!(first.str("kind"), Some("RecordType" | "EnumType")))?;
        tag(decl).filter(|(_, _, name)| name.is_empty())
    })
}

/// `union Event::(unnamed at ev.h:6:3)[2]` → (`union`, `[2]`): the type of a field
/// whose struct or union has no name.
fn unnamed_type(q: &str) -> Option<(&str, &str)> {
    if !q.contains("(unnamed") && !q.contains("(anonymous") {
        return None;
    }
    let kind = ["union", "struct"].into_iter().find(|k| q.split_whitespace().any(|w| w == *k))?;
    Some((kind, &q[q.rfind(')')? + 1..]))
}

/// Remembers a struct or a union and those declared inside it. One without a name
/// is called after its field: `struct Event { union { ... } data; }` has the type
/// `Event_data`; a field without a name is `anon1`, `anon2`...
fn add_record(n: &Json, name: &str, recs: &mut Vec<Record>, records: &mut HashMap<String, usize>) -> usize {
    let mut fields = Vec::new();
    let mut unnamed: Option<&Json> = None;
    let mut count = 0;
    for f in n.items("inner") {
        match f.str("kind") {
            Some("RecordDecl") => match f.str("name") {
                Some(inner) if !inner.is_empty() => {
                    add_record(f, inner, recs, records);
                }
                _ => unnamed = Some(f),
            },
            Some("FieldDecl") => {
                let mut fname = f.str("name").unwrap_or("").to_string();
                let mut text = f.qual().unwrap_or("").to_string();
                if let (Some((kind, rest)), Some(decl)) = (unnamed_type(&text), unnamed) {
                    if fname.is_empty() {
                        count += 1;
                        fname = format!("anon{count}");
                    }
                    let inner = format!("{name}_{fname}");
                    text = format!("{kind} {inner}{rest}");
                    add_record(decl, &inner, recs, records);
                }
                fields.push((fname, text, f.flag("isBitfield")));
            }
            _ => {}
        }
    }
    let rec = Record { name: name.to_string(), union: n.str("tagUsed") == Some("union"), complete: n.flag("completeDefinition"), fields };
    // A later full definition replaces an earlier forward declaration.
    match records.get(name).copied().filter(|_| !name.is_empty()) {
        Some(i) => {
            if rec.complete || !recs[i].complete {
                recs[i] = rec;
            }
            i
        }
        None => {
            recs.push(rec);
            if !name.is_empty() {
                records.insert(name.to_string(), recs.len() - 1);
            }
            recs.len() - 1
        }
    }
}

fn generate(ast: &Json, macros: &str) -> String {
    let top = ast.items("inner");
    let mut typedefs: HashMap<String, String> = HashMap::default();
    let mut recs: Vec<Record> = Vec::new();
    let mut rec_ids: HashMap<String, usize> = HashMap::default(); // clang id → record
    let mut records: HashMap<String, usize> = HashMap::default();
    let mut enums: HashSet<String> = HashSet::default();
    let mut enum_consts: Vec<(String, i128)> = Vec::new();
    let mut funcs: Vec<&Json> = Vec::new();

    // `typedef struct { ... } name;` – the unnamed struct gets the typedef's name (clang id → name).
    let typedef_names: HashMap<String, String> = top
        .iter()
        .filter(|n| n.str("kind") == Some("TypedefDecl"))
        .filter_map(|n| typedef_tag(n).filter(|(_, _, tag)| tag.is_empty()).and_then(|(id, _, _)| Some((id, n.str("name")?.to_string()))))
        .collect();

    for n in top {
        if n.flag("isImplicit") {
            continue;
        }
        match n.str("kind").unwrap_or("") {
            "RecordDecl" => {
                let id = n.str("id").unwrap_or("");
                let name = n.str("name").or_else(|| typedef_names.get(id).map(String::as_str)).unwrap_or("");
                let r = add_record(n, name, &mut recs, &mut records);
                rec_ids.insert(id.to_string(), r);
            }
            "TypedefDecl" => {
                let Some(name) = n.str("name") else { continue };
                let q = n.qual().unwrap_or("").to_string();
                if let Some((id, kind, _)) = typedef_tag(n) {
                    if kind == "RecordDecl" {
                        if let Some(&r) = rec_ids.get(&id) {
                            records.entry(name.to_string()).or_insert(r);
                        }
                    } else if kind == "EnumDecl" {
                        enums.insert(name.to_string());
                    }
                }
                if q.starts_with("enum ") {
                    enums.insert(name.to_string());
                }
                typedefs.insert(name.to_string(), q);
            }
            "EnumDecl" => {
                let mut next: i128 = 0;
                for c in n.items("inner").iter().filter(|c| c.str("kind") == Some("EnumConstantDecl")) {
                    let value = c.items("inner").iter().find_map(|e| match e.get("value") {
                        Some(Json::Str(v)) | Some(Json::Num(v)) => v.parse::<i128>().ok(),
                        _ => None,
                    });
                    let v = value.unwrap_or(next);
                    next = v + 1;
                    if let Some(name) = c.str("name") {
                        enum_consts.push((name.to_string(), v));
                    }
                }
            }
            "FunctionDecl" => funcs.push(n),
            _ => {}
        }
    }

    // Flint names: functions first, then structs, constants and type names.
    let mut taken: HashSet<String> = HashSet::default();
    let mut skipped: BTreeMap<String, String> = BTreeMap::new();
    let mut fn_out: Vec<(String, String)> = Vec::new();
    let mut fn_names: HashSet<String> = HashSet::default();
    for f in &funcs {
        if let Some(name) = f.str("name") {
            if usable(name) && !RESERVED.contains(&name) {
                fn_names.insert(name.to_string());
            }
        }
    }
    let names: Vec<String> = recs
        .iter()
        .map(|r| {
            let base = safe(&r.name);
            if fn_names.contains(&r.name) { format!("struct_{}", r.name) } else { base }
        })
        .collect();
    let types = Types { typedefs: &typedefs, records: &records, names: &names, enums: &enums };

    // Functions.
    let mut seen: HashSet<String> = HashSet::default();
    for f in &funcs {
        let Some(name) = f.str("name") else { continue };
        if !usable(name) || !seen.insert(name.to_string()) {
            continue;
        }
        if RESERVED.contains(&name) {
            skipped.insert(name.into(), "its name is a Flint keyword".into());
            continue;
        }
        if f.str("storageClass") == Some("static") || f.flag("inline") {
            skipped.insert(name.into(), "it is `static` or `inline` in the header, so no library has it".into());
            continue;
        }
        let q = f.qual().unwrap_or("");
        let Some(ret_text) = return_part(q) else {
            skipped.insert(name.into(), format!("Flint cannot read its type `{q}`"));
            continue;
        };
        let check = |t: &CType| -> Result<String, String> {
            match t {
                CType::Struct(_) => Err("it takes or returns a struct or a union by value (Flint passes them to C by pointer)".into()),
                CType::Array(..) => Err("it takes an array by value".into()),
                t => t.flint().ok_or_else(|| format!("it uses {}", t.why())),
            }
        };
        let ret = match check(&types.resolve(ret_text, 0)) {
            Ok(r) => r,
            Err(e) => {
                skipped.insert(name.into(), e);
                continue;
            }
        };
        let mut params = Vec::new();
        let mut bad = None;
        let mut pnames: HashSet<String> = HashSet::default();
        for (i, p) in f.items("inner").iter().filter(|p| p.str("kind") == Some("ParmVarDecl")).enumerate() {
            let t = types.resolve(p.qual().unwrap_or(""), 0);
            match check(&t) {
                Ok(t) => {
                    let mut pn = p.str("name").filter(|n| usable(n)).map(safe).unwrap_or_else(|| format!("p{i}"));
                    if !pnames.insert(pn.clone()) {
                        pn = format!("p{i}");
                    }
                    params.push(format!("{t} {pn}"));
                }
                Err(e) => {
                    bad = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = bad {
            skipped.insert(name.into(), e);
            continue;
        }
        if f.flag("variadic") {
            params.push("...".into());
        }
        taken.insert(name.to_string());
        fn_out.push((name.to_string(), format!("pub extern \"C\" {ret} fn {name}({});", params.join(", "))));
    }

    // Structs and unions: one is written out with its fields only when every field
    // can be used; otherwise it is opaque (only pointers to it are used).
    let mut opaque: Vec<bool> = recs.iter().map(|r| !r.complete || r.fields.is_empty() && r.union || r.fields.iter().any(|f| f.2 || f.0.is_empty())).collect();
    let mut field_types: Vec<Vec<Option<String>>> = recs.iter().map(|r| r.fields.iter().map(|f| types.resolve(&f.1, 0).flint()).collect()).collect();
    loop {
        let mut changed = false;
        for (i, r) in recs.iter().enumerate() {
            if opaque[i] {
                continue;
            }
            let bad = field_types[i].iter().any(Option::is_none)
                || r.fields.iter().any(|f| by_value(&types.resolve(&f.1, 0)).is_some_and(|n| names.iter().position(|x| *x == n).is_some_and(|j| opaque[j])));
            if bad {
                opaque[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Structs and unions that lie in a union.
    let in_union: HashSet<String> = recs.iter().filter(|r| r.union).flat_map(|r| &r.fields).filter_map(|f| by_value(&types.resolve(&f.1, 0))).collect();
    let mut out = String::new();
    let mut struct_out = Vec::new();
    let mut struct_seen = HashSet::default();
    for (i, r) in recs.iter().enumerate() {
        let name = &names[i];
        // Every struct is written (also `_IO_FILE`): other declarations may point to it.
        if !ident(&r.name) || !struct_seen.insert(name.clone()) || taken.contains(name) {
            continue;
        }
        taken.insert(name.clone());
        // (a union must have a field, so an opaque one is an empty struct)
        let kind = if r.union && !opaque[i] { "union" } else { "struct" };
        let mut text = format!("pub extern \"C\" {kind} {name} {{");
        if opaque[i] {
            if r.complete {
                text.push_str(" } // fields not usable from Flint: only pointers to it");
            } else {
                text.push_str(" } // its fields are not in the header: only pointers to it");
            }
        } else {
            text.push('\n');
            let mut fnames = HashSet::default();
            for (f, t) in r.fields.iter().zip(field_types[i].iter_mut()) {
                let mut n = safe(&f.0);
                if !fnames.insert(n.clone()) {
                    n = format!("{n}_");
                }
                let _ = writeln!(text, "    pub {} {n};", t.take().unwrap_or_default());
            }
            text.push('}');
        }
        if in_union.contains(name) && !opaque[i] {
            // A union does not clean up its fields; a C type has nothing to clean up.
            let _ = write!(text, "\nimpl NoDrop for {name} {{ }}");
        }
        struct_out.push(text);
    }

    // Constants: enum values, then `#define NAME value`.
    let mut const_out = Vec::new();
    let mut ints: HashMap<String, (i128, &'static str)> = HashMap::default();
    for (name, v) in &enum_consts {
        if !usable(name) || taken.contains(name) || RESERVED.contains(&name.as_str()) {
            continue;
        }
        let ty = int_type(*v, false);
        taken.insert(name.clone());
        ints.insert(name.clone(), (*v, ty));
        const_out.push(format!("pub const {ty} {name} = {v};"));
    }
    for line in macros.lines() {
        let Some(rest) = line.strip_prefix("#define ") else { continue };
        let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
        if name.contains('(') || !usable(name) || taken.contains(name) || RESERVED.contains(&name) {
            continue;
        }
        match macro_value(value.trim(), &ints) {
            Some(Const::Int(v, ty)) => {
                ints.insert(name.to_string(), (v, ty));
                const_out.push(format!("pub const {ty} {name} = {v};"));
            }
            Some(Const::Float(f)) => const_out.push(format!("pub const f64 {name} = {f};")),
            Some(Const::Text(s)) => const_out.push(format!("pub const string {name} = \"{s}\";")),
            None => continue,
        }
        taken.insert(name.to_string());
    }

    // Type names: `typedef unsigned long uLong;` → `pub type uLong = u64;`.
    let mut alias_out = Vec::new();
    let mut tds: Vec<(&String, &String)> = typedefs.iter().collect();
    tds.sort();
    for (name, _) in tds {
        if !usable(name) || taken.contains(name) || RESERVED.contains(&name.as_str()) {
            continue;
        }
        let t = types.resolve(name, 0);
        let ok = match &t {
            CType::Int(..) | CType::F32 | CType::F64 | CType::Bool => true,
            CType::Struct(n) => n != name,
            _ => false,
        };
        if let (true, Some(text)) = (ok, t.flint()) {
            taken.insert(name.clone());
            alias_out.push(format!("pub type {name} = {text};"));
        }
    }

    for (title, items) in [("Types", &struct_out), ("Type names", &alias_out), ("Functions", &fn_out.iter().map(|f| f.1.clone()).collect()), ("Constants", &const_out)] {
        if items.is_empty() {
            continue;
        }
        let _ = writeln!(out, "// {title}\n");
        for i in items.iter() {
            out.push_str(i);
            out.push('\n');
        }
        out.push('\n');
    }
    if !skipped.is_empty() {
        out.push_str("// Not imported:\n");
        for (name, why) in &skipped {
            let _ = writeln!(out, "// skipped: {name}: {why}");
        }
    }
    out
}

/// The struct a field holds by value (directly or as array elements).
fn by_value(t: &CType) -> Option<String> {
    match t {
        CType::Struct(n) => Some(n.clone()),
        CType::Array(e, _) => by_value(e),
        _ => None,
    }
}

/// `int (const char *, int)` → `int`; `const char *(void)` → `const char *`.
fn return_part(q: &str) -> Option<&str> {
    let q = q.trim();
    if !q.ends_with(')') {
        return None;
    }
    let mut depth = 0;
    for (i, c) in q.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    let r = q[..i].trim();
                    return (!r.is_empty() && !r.ends_with('(')).then_some(r);
                }
            }
            _ => {}
        }
    }
    None
}

enum Const {
    Int(i128, &'static str),
    Float(String),
    Text(String),
}

fn int_type(v: i128, unsigned: bool) -> &'static str {
    match (unsigned, v) {
        (false, v) if i32::try_from(v).is_ok() => "i32",
        (false, v) if i64::try_from(v).is_ok() => "i64",
        (true, v) if u32::try_from(v).is_ok() => "u32",
        (_, v) if u64::try_from(v).is_ok() => "u64",
        _ => "i64",
    }
}

/// The value of an object-like `#define`: a number, a text, or a simple
/// expression of numbers and earlier integer constants (`(1 << 3)`, `-1`).
fn macro_value(text: &str, ints: &HashMap<String, (i128, &'static str)>) -> Option<Const> {
    if text.is_empty() {
        return None;
    }
    if text.starts_with('"') {
        let inner = text.strip_prefix('"')?.strip_suffix('"')?;
        if inner.contains(['"', '\\']) || !inner.chars().all(|c| (' '..='~').contains(&c)) {
            return None;
        }
        return Some(Const::Text(inner.to_string()));
    }
    let toks = tokens(text)?;
    if toks.len() == 1 || (toks.len() == 3 && toks[0] == "(") {
        let t = if toks.len() == 1 { &toks[0] } else { &toks[1] };
        if let Some(f) = float_literal(t) {
            return Some(Const::Float(f));
        }
    }
    let mut p = Expr { toks: &toks, i: 0, ints, unsigned: false };
    let v = p.or()?;
    if p.i != toks.len() {
        return None;
    }
    let ty = int_type(v, p.unsigned);
    // Flint has no negative unsigned numbers: such a value is skipped.
    if v < 0 && ty.starts_with('u') {
        return None;
    }
    Some(Const::Int(v, ty))
}

fn float_literal(t: &str) -> Option<String> {
    let t = t.trim_end_matches(['f', 'F', 'l', 'L']);
    if !t.contains(['.', 'e', 'E']) || t.starts_with("0x") || t.starts_with("0X") {
        return None;
    }
    let v: f64 = t.parse().ok()?;
    let s = format!("{v:?}");
    let ok = s.contains('.') && !s.contains(['e', 'E', 'i', 'N']);
    ok.then_some(s)
}

fn tokens(text: &str) -> Option<Vec<String>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || ((b[i] == b'+' || b[i] == b'-') && matches!(b[i - 1], b'e' | b'E') && b[s].is_ascii_digit() && !text[s..i].starts_with("0x"))) {
                i += 1;
            }
            out.push(text[s..i].to_string());
        } else if (c == b'<' || c == b'>') && b.get(i + 1) == Some(&c) {
            out.push(text[i..i + 2].to_string());
            i += 2;
        } else if b"()+-*/%&|^~".contains(&c) {
            out.push((c as char).to_string());
            i += 1;
        } else {
            return None;
        }
    }
    Some(out)
}

struct Expr<'a> {
    toks: &'a [String],
    i: usize,
    ints: &'a HashMap<String, (i128, &'static str)>,
    unsigned: bool,
}

impl Expr<'_> {
    fn peek(&self) -> Option<&str> {
        self.toks.get(self.i).map(String::as_str)
    }
    fn bin(&mut self, ops: &[&str], next: fn(&mut Self) -> Option<i128>) -> Option<i128> {
        let mut v = next(self)?;
        while let Some(op) = self.peek().filter(|o| ops.contains(o)).map(str::to_string) {
            self.i += 1;
            let r = next(self)?;
            v = match op.as_str() {
                "|" => v | r,
                "^" => v ^ r,
                "&" => v & r,
                "<<" => v.checked_shl(u32::try_from(r).ok().filter(|r| *r < 64)?)?,
                ">>" => v >> u32::try_from(r).ok().filter(|r| *r < 64)?,
                "+" => v + r,
                "-" => v - r,
                "*" => v.checked_mul(r)?,
                "/" => v.checked_div(r)?,
                "%" => v.checked_rem(r)?,
                _ => return None,
            };
            if v.unsigned_abs() > u64::MAX as u128 {
                return None;
            }
        }
        Some(v)
    }
    fn or(&mut self) -> Option<i128> {
        self.bin(&["|"], Self::xor)
    }
    fn xor(&mut self) -> Option<i128> {
        self.bin(&["^"], Self::and)
    }
    fn and(&mut self) -> Option<i128> {
        self.bin(&["&"], Self::shift)
    }
    fn shift(&mut self) -> Option<i128> {
        self.bin(&["<<", ">>"], Self::add)
    }
    fn add(&mut self) -> Option<i128> {
        self.bin(&["+", "-"], Self::mul)
    }
    fn mul(&mut self) -> Option<i128> {
        self.bin(&["*", "/", "%"], Self::unary)
    }
    fn unary(&mut self) -> Option<i128> {
        let t = self.peek()?.to_string();
        self.i += 1;
        match t.as_str() {
            "-" => Some(-self.unary()?),
            "+" => self.unary(),
            "~" => Some(!self.unary()? & if self.unsigned { u64::MAX as i128 } else { -1 }),
            "(" => {
                let v = self.or()?;
                (self.peek() == Some(")")).then(|| self.i += 1)?;
                Some(v)
            }
            _ => {
                if let Some((v, ty)) = self.ints.get(&t) {
                    if ty.starts_with('u') {
                        self.unsigned = true;
                    }
                    return Some(*v);
                }
                let lower = t.to_ascii_lowercase();
                let digits = lower.trim_end_matches(['u', 'l']);
                if lower[digits.len()..].contains('u') {
                    self.unsigned = true;
                }
                if let Some(h) = digits.strip_prefix("0x") {
                    i128::from_str_radix(h, 16).ok()
                } else if digits.len() > 1 && digits.starts_with('0') {
                    i128::from_str_radix(&digits[1..], 8).ok()
                } else {
                    digits.parse().ok()
                }
            }
        }
    }
}
