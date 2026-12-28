//! `[windows] icon = "game.ico"` in flint.toml: the icon as a resource file
//! (`.res`), which the linker puts into the `.exe`. It is what `rc` makes of
//! `1 ICON "game.ico"`; the format is simple, so no other program is needed.

/// The `.res` file for the content of an `.ico` file.
pub fn resource(ico: &[u8]) -> Result<Vec<u8>, String> {
    let u16_at = |i: usize| ico.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |i: usize| ico.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let count = match (u16_at(0), u16_at(2), u16_at(4)) {
        (Some(0), Some(1), Some(n)) if n > 0 => n,
        _ => return Err("it is not an `.ico` file (a picture such as `.png` must be converted to one)".to_string()),
    };
    // Every resource file starts with an empty resource.
    let mut out = Vec::new();
    entry(&mut out, 0, 0, 0, 0, &[]);
    // The group lists the pictures (sizes) by the numbers of their resources.
    let mut group = ico[..6].to_vec();
    for id in 1..=count {
        let at = 6 + 16 * (id as usize - 1);
        let picture = u32_at(at + 8).zip(u32_at(at + 12)).and_then(|(size, start)| ico.get(start..start.checked_add(size)?));
        let Some(picture) = picture else { return Err(format!("the file is damaged: picture {id} of {count} is not whole")) };
        entry(&mut out, RT_ICON, id, 0x1010, ENGLISH, picture);
        group.extend(&ico[at..at + 12]);
        group.extend(id.to_le_bytes());
    }
    entry(&mut out, RT_GROUP_ICON, 1, 0x1030, ENGLISH, &group);
    Ok(out)
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const ENGLISH: u16 = 0x409;

/// One resource: a header of 32 bytes and the data, filled up to a multiple of 4.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    // (0xFFFF: a number follows, not a text)
    for v in [0xFFFF, kind, 0xFFFF, name] {
        out.extend(v.to_le_bytes());
    }
    out.extend([0; 4]); // the version of the data
    out.extend(flags.to_le_bytes());
    out.extend(language.to_le_bytes());
    out.extend([0; 8]); // the version and characteristics
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}
