//! Every name of a program gets a new one at once: what `defs.rs` misses is then an error.

use super::*;

/// Names in the standard library that the compiler calls.
const KNOWN: &[&str] = &["quoteParts"];

/// Renames all declarations of `file` and its modules (not those of the standard library) and
/// gives the names the compiler could not follow.
fn rename_all(file: &str) -> Result<Vec<String>, String> {
    let file = plain(&Path::new(env!("CARGO_MANIFEST_DIR")).join(file));
    let main = file.with_file_name("main.fl");
    let world = World { main: main.is_file().then_some(main), root: file.parent().unwrap().to_path_buf(), std_dir: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("std")), file: file.clone(), texts: Vec::new(), known: Default::default() };
    let l = world.program(&file, &crate::cfg::Setting::current(true))?;
    let mut number: HashMap<Key, usize> = HashMap::default();
    let mut edits: BTreeMap<Key, Edit> = BTreeMap::new();
    for (_, d) in &l.links {
        let k = l.key(d).unwrap();
        // (what the compiler itself calls has a fixed name)
        if number.contains_key(&k) || world.in_std(&file) && (k.0 != world.number(&file) || KNOWN.contains(&l.text(d))) {
            continue;
        }
        let mut family = HashSet::from_iter([k]);
        l.grow(&mut family);
        if world.in_std(&file) && family.iter().any(|k| k.0 != world.number(&file)) {
            continue;
        }
        let n = number.len();
        number.extend(family.iter().map(|k| (*k, n)));
        let name = l.text(d).to_string();
        // (a field may be called like a word of the language: `copy`)
        if world.fixed(&l, &family, &name).is_some() {
            continue;
        }
        // (`deref` and `derefMut` must call the parameter of their `impl`s the same)
        let new = if name.len() == 1 { format!("{name}Zq") } else { format!("{name}Zq{n}") };
        let defs = l.declared(&family);
        let uses = l.links.iter().filter(|x| defs.contains(&x.1.start) && l.text(&x.0) == name).map(|x| x.0.clone());
        edits.extend(edits_at(&l, uses, &new, true).into_iter().map(|e| ((e.file, e.span.start), e)));
    }
    world.verify(&[&l], &edits.values().collect::<Vec<_>>(), &format!("{}", file.display()))?;
    let known: HashSet<usize> = l.links.iter().map(|x| x.0.start).collect();
    let names: HashSet<&str> = edits.values().map(|e| &l.project.files[l.files.iter().position(|f| f.1 == Some(e.file)).unwrap()].src[e.span.clone()]).collect();
    Ok(l.words.iter().flatten().filter(|w| w.0 && l.open(&w.1, &Default::default()) && !known.contains(&w.1.start) && names.contains(l.text(&w.1)) && l.key(&w.1).unwrap().0 == world.number(&file)).map(|w| format!("{} {}", l.text(&w.1), l.place(&w.1))).collect())
}

/// `FLINT_RENAME="a.fl b.fl" cargo test --release every_name -- --ignored --nocapture`
#[test]
#[ignore = "for looking at more files"]
fn every_name_of() {
    for f in std::env::var("FLINT_RENAME").unwrap_or_default().split_whitespace() {
        match rename_all(f) {
            Ok(left) if left.is_empty() => println!("ok   {f}"),
            Ok(left) => println!("left {f}: {}", left.join(", ")),
            Err(e) => println!("FAIL {f}: {e}"),
        }
    }
}

/// The programs with the most kinds of names, with nothing left out.
#[test]
fn every_name_can_be_renamed() {
    std::thread::scope(|s| {
        for f in ["examples/generics.fl", "examples/modules/main.fl", "examples/closures.fl", "examples/serde.fl"] {
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, move || assert_eq!(rename_all(f), Ok(Vec::new()), "{f}")).unwrap();
        }
    });
}
