//! Pretty error output with `ariadne`.

use ariadne::{Color, Config, IndexType, Label, Report, ReportKind, Source};

use crate::error::Diag;

/// `String` and the names of `std::core` are imported into every file, so
/// messages call them just `String`, `Deref`...
pub fn tidy_text(text: &str) -> String {
    tidy(text)
}

fn tidy(text: &str) -> String {
    text.replace("std::heap::String", "String").replace("std::core::", "")
}

pub fn report(file: &str, src: &str, d: &Diag, kind: &str, out: &mut dyn std::io::Write) {
    let color = if kind == "Warning" { Color::Yellow } else { Color::Red };
    let d = &tidy_diag(d);
    let label_text = d.label.clone().unwrap_or_else(|| d.msg.clone());
    let mut builder = Report::build(ReportKind::Custom(kind, color), file, d.span.start)
        .with_config(Config::default().with_index_type(IndexType::Byte))
        .with_message(&d.msg)
        .with_label(
            Label::new((file, d.span.clone()))
                .with_message(label_text)
                .with_color(color),
        );
    for (span, text) in &d.notes {
        builder = builder.with_label(
            Label::new((file, span.clone()))
                .with_message(text)
                .with_color(Color::Blue),
        );
    }
    if let Some(help) = &d.help {
        builder = builder.with_help(help);
    }
    let _ = builder.finish().write((file, Source::from(src)), out);
}

fn tidy_diag(d: &Diag) -> Diag {
    let mut d = d.clone();
    d.msg = tidy(&d.msg);
    d.label = d.label.as_deref().map(tidy);
    d.help = d.help.as_deref().map(tidy);
    for n in &mut d.notes {
        n.1 = tidy(&n.1);
    }
    d
}

/// Line and column (both from 0) of a byte offset; the column counts UTF-16
/// code units, as editors such as VS Code do.
pub fn position(src: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(src.len());
    while !src.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &src[..offset];
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let col = src[line_start..offset].encode_utf16().count();
    (line, col)
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn json_range(src: &str, span: &std::ops::Range<usize>) -> String {
    let (sl, sc) = position(src, span.start);
    let (el, ec) = position(src, span.end.max(span.start));
    format!(
        "{{\"start\":{{\"line\":{sl},\"col\":{sc}}},\"end\":{{\"line\":{el},\"col\":{ec}}}}}"
    )
}

/// Diagnostics as a JSON array (used by `flint check --json` and editors).
/// Lines and columns start at 0.
pub fn to_json(src: &str, diags: &[Diag], severity: &str) -> String {
    let items: Vec<String> = diags
        .iter()
        .map(|d| {
            let d = &tidy_diag(d);
            let notes: Vec<String> = d
                .notes
                .iter()
                .map(|(span, text)| {
                    format!(
                        "{{\"range\":{},\"message\":{}}}",
                        json_range(src, span),
                        json_str(text)
                    )
                })
                .collect();
            format!(
                "{{\"severity\":\"{severity}\",\"message\":{},\"label\":{},\"help\":{},\"range\":{},\"notes\":[{}]}}",
                json_str(&d.msg),
                d.label.as_deref().map_or("null".to_string(), json_str),
                d.help.as_deref().map_or("null".to_string(), json_str),
                json_range(src, &d.span),
                notes.join(",")
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}
