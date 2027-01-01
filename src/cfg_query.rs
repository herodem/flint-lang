//! Editors ask about a file as a whole, also about the code that `#[cfg(...)]` leaves out
//! of the program now. `flint def` and `flint complete` read the program under a setting
//! where the code at the cursor is a part of it. `flint refs` reads it under several
//! settings, so that every part is there at least once, and puts the uses together.

use std::path::{Path, PathBuf};

use crate::cfg::{Setting, ASSUMED};
use crate::cfg_attr::{setting_at, Region};
use crate::error::Span;
use crate::modules::{self, Project, Tests};
use crate::tables::{HashMap, HashSet};
use crate::Loaded;

/// More settings than this are not tried for one question.
pub const MOST_SETTINGS: usize = 24;

type Load<'a> = &'a (dyn Fn() -> Loaded + Sync);

pub fn assume(s: &Setting) {
    if let Ok(mut t) = modules::TESTS.lock() {
        *t = if s.test() { Tests::Check } else { Tests::LeaveOut };
    }
    if let Ok(mut a) = ASSUMED.lock() {
        *a = Some(s.clone());
    }
}

/// The code at the cursor is to be a part of the program.
pub fn look_at(text: &str, line: usize, col: usize) {
    let now = Setting::current(true);
    if let Some(s) = setting_at(text, crate::complete::offset(text, line, col), &now).filter(|s| *s != now) {
        assume(&s);
    }
}

/// The program with the file, also when a `use` that is left out now leads to it.
pub fn load_with_file(load: Load) -> Loaded {
    let first = load();
    let now = Setting::current(true);
    let mut tried: Vec<Setting> = vec![now.clone()];
    for r in first.regions_of_main.iter().filter(|r| !r.active) {
        let Some(s) = now.with(&r.conditions).filter(|s| !tried.contains(s)) else { continue };
        if tried.len() > MOST_SETTINGS {
            break;
        }
        assume(&s);
        let l = load();
        if l.regions_of_main.is_empty() {
            return l;
        }
        tried.push(s);
    }
    assume(&now);
    first
}

/// A name in a file: the file and the bytes in it.
type Place = (PathBuf, usize, usize);

/// What the program says under one setting.
#[derive(Default)]
struct Pass {
    /// (use, declaration), in the order of the program.
    pairs: Vec<(Place, Place)>,
    /// The locations for the answer; code made by generators has none.
    json: HashMap<Place, String>,
    at_cursor: Option<Place>,
    /// The parts with a condition, `true`: in the program now.
    regions: Vec<(Place, Region)>,
}

fn place(project: &Project, s: &Span) -> Place {
    let f = &project.files[project.file_at(s.start)];
    (f.path.clone(), s.start - f.base, s.end - f.base)
}

fn pass(load: Load, file: &Path, line: usize, col: usize) -> Pass {
    let Loaded { project, result, focus, regions_of_main } = load();
    let mut out = Pass::default();
    let own = |r: &&Region| {
        let i = project.file_at(r.span.start);
        project.origin_at(r.span.start).is_none() && (i == focus || !project.files[i].module.starts_with("std::"))
    };
    out.regions = project.regions.iter().filter(own).map(|r| (place(&project, &r.span), r.clone())).collect();
    // (the main file does not lead here: its parts have places in a project that is gone)
    out.regions.extend(regions_of_main.into_iter().map(|r| ((file.join("main#"), r.span.start, r.span.end), r)));
    let Ok(program) = result else { return out };
    crate::defs::start();
    let _ = crate::checker::check(program.clone());
    let refs = crate::defs::collect(&program, &project);
    let offset = crate::offset_of(&project, focus, line, col);
    out.at_cursor = refs.at(offset).map(|p| place(&project, &p.1));
    for (u, d) in &refs.pairs {
        let (u_at, d_at) = (place(&project, u), place(&project, d));
        for (span, at) in [(u, &u_at), (d, &d_at)] {
            if !out.json.contains_key(at) && project.origin_at(span.start).is_none() {
                out.json.insert(at.clone(), crate::json_location(&project, span));
            }
        }
        out.pairs.push((u_at, d_at));
    }
    out
}

/// The program under every setting that is needed to see all its parts.
fn passes(load: Load, file: &Path, line: usize, col: usize) -> Vec<Pass> {
    let first = Setting::current(true);
    let mut settings = vec![first];
    let mut out: Vec<Pass> = Vec::new();
    let mut seen: HashSet<Place> = HashSet::default();
    while let Some(s) = settings.get(out.len()).cloned() {
        if out.len() > 0 {
            assume(&s);
        }
        // (A thread of its own: the checker keeps its tables of types per thread.)
        let p = crate::on_thread(|| pass(load, file, line, col));
        seen.extend(p.regions.iter().filter(|r| r.1.active).map(|r| r.0.clone()));
        out.push(p);
        if out.len() < settings.len() {
            continue;
        }
        // One more setting, for a part that no program had yet.
        let more = out.iter().zip(&settings).flat_map(|(p, s)| p.regions.iter().map(move |r| (s, r))).filter(|(_, r)| !r.1.active && !seen.contains(&r.0));
        let next = more.filter_map(|(s, r)| s.with(&r.1.conditions)).find(|n| !settings.contains(n));
        if settings.len() < MOST_SETTINGS {
            settings.extend(next);
        }
    }
    out
}

/// All uses of the declaration that the name at the cursor means, in all passes. Two
/// functions `open`, one for Windows and one for the rest, are one name: a call that means
/// the first in one program means the second in another.
fn uses(passes: &[Pass]) -> Vec<Place> {
    let Some(start) = passes.iter().find_map(|p| p.at_cursor.clone()) else { return Vec::new() };
    let mut targets: Vec<HashMap<&Place, Vec<&Place>>> = Vec::new();
    let mut decls: Vec<HashSet<&Place>> = Vec::new();
    for p in passes {
        let mut t: HashMap<&Place, Vec<&Place>> = HashMap::default();
        p.pairs.iter().for_each(|(u, d)| t.entry(u).or_default().push(d));
        targets.push(t);
        decls.push(p.pairs.iter().map(|x| &x.1).collect());
    }
    let mut found: Vec<Place> = vec![start];
    let mut out: HashSet<Place> = HashSet::default();
    let mut k = 0;
    while let Some(d) = found.get(k).cloned() {
        k += 1;
        out.insert(d.clone());
        let (with, without): (Vec<usize>, Vec<usize>) = (0..passes.len()).partition(|&i| decls[i].contains(&d));
        let mine: HashSet<&Place> = with.iter().flat_map(|&i| passes[i].pairs.iter()).filter(|p| p.1 == d).map(|p| &p.0).collect();
        for u in &mine {
            let known: Vec<&Place> = with.iter().filter_map(|&i| targets[i].get(*u)).flatten().copied().collect();
            for t in without.iter().filter_map(|&i| targets[i].get(*u)).flatten() {
                if !known.contains(t) && !found.contains(t) {
                    found.push((*t).clone());
                }
            }
        }
        out.extend(mine.into_iter().cloned());
    }
    out.into_iter().collect()
}

/// The answer of `flint refs`: a list of locations.
pub fn references(load: Load, file: &Path, line: usize, col: usize) -> String {
    let passes = passes(load, file, line, col);
    let mut found = uses(&passes);
    // The file with the cursor first.
    found.sort_by_key(|p| (p.0 != file, p.clone()));
    let items: Vec<&str> = found.iter().filter_map(|u| passes.iter().find_map(|p| p.json.get(u))).map(String::as_str).collect();
    format!("[{}]", items.join(","))
}
