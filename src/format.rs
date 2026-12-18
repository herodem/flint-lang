//! C#-style composite formatting for `string::format(text, args...)`:
//! `{0}`, `{1,8}`, `{0,-8}`, `{0:F2}`, `{1,10:N0}`, `{{` and `}}`.

/// One part of a format text.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Text(String),
    Hole {
        index: usize,
        /// Width; positive = right-aligned, negative = left-aligned.
        align: i64,
        spec: Option<Spec>,
    },
}

/// A format specifier: a letter and an optional number (`F2`, `D5`, `x`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    pub letter: char,
    pub digits: Option<usize>,
}

/// What kind of value a placeholder gets; decides which specifiers fit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Int,
    Float,
    Other,
}

const MAX_DIGITS: usize = 99;
const MAX_ALIGN: i64 = 1000;

/// Splits a format text into pieces; the error says what is wrong.
pub fn parse(text: &str) -> Result<Vec<Piece>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut pieces = Vec::new();
    let mut lit = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '{' {
            if chars.get(i + 1) == Some(&'{') {
                lit.push('{');
                i += 2;
                continue;
            }
            let start = i;
            let Some(len) = chars[i + 1..].iter().position(|&c| c == '}') else {
                return Err(format!("`{{` at position {start} has no closing `}}` (write `{{{{` for the character `{{` itself)"));
            };
            let inner: String = chars[i + 1..i + 1 + len].iter().collect();
            if inner.contains('{') {
                return Err(format!("`{{` at position {start} has no closing `}}` (write `{{{{` for the character `{{` itself)"));
            }
            if !lit.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut lit)));
            }
            pieces.push(parse_hole(&inner)?);
            i += len + 2;
        } else if c == '}' {
            if chars.get(i + 1) == Some(&'}') {
                lit.push('}');
                i += 2;
                continue;
            }
            return Err(format!("`}}` at position {i} has no opening `{{` (write `}}}}` for the character `}}` itself)"));
        } else {
            lit.push(c);
            i += 1;
        }
    }
    if !lit.is_empty() {
        pieces.push(Piece::Text(lit));
    }
    Ok(pieces)
}

/// `0`, `1,8`, `0,-8`, `0:F2`, `1,10:N0` (spaces around the number and alignment allowed).
fn parse_hole(inner: &str) -> Result<Piece, String> {
    let shown = format!("{{{inner}}}");
    let (head, spec) = match inner.split_once(':') {
        Some((h, s)) => (h, Some(s)),
        None => (inner, None),
    };
    let (idx, align) = match head.split_once(',') {
        Some((i, a)) => (i, Some(a)),
        None => (head, None),
    };
    let idx = idx.trim();
    if idx.is_empty() || !idx.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("`{shown}` needs the number of an argument, e.g. `{{0}}`"));
    }
    let index: usize = idx.parse().map_err(|_| format!("`{shown}`: the argument number is too big"))?;
    let align = match align {
        None => 0,
        Some(a) => {
            let a = a.trim();
            let ok = !a.is_empty() && a.strip_prefix('-').unwrap_or(a).chars().all(|c| c.is_ascii_digit())
                && a != "-";
            if !ok {
                return Err(format!("`{shown}`: the width after `,` must be a whole number, e.g. `{{0,8}}` or `{{0,-8}}`"));
            }
            match a.parse::<i64>() {
                Ok(v) if v.abs() <= MAX_ALIGN => v,
                _ => return Err(format!("`{shown}`: the width can be at most {MAX_ALIGN}")),
            }
        }
    };
    let spec = match spec {
        None => None,
        Some(s) => Some(parse_spec(s, &shown)?),
    };
    Ok(Piece::Hole { index, align, spec })
}

fn parse_spec(s: &str, shown: &str) -> Result<Spec, String> {
    let mut it = s.chars();
    let Some(letter) = it.next() else {
        return Err(format!("`{shown}`: a format letter must follow `:`, e.g. `{{0:F2}}`"));
    };
    if !"DdXxNnFfEePpGg".contains(letter) {
        return Err(format!(
            "`{shown}`: unknown format `{s}`; Flint knows D, X, N, F, E, P and G (e.g. `F2`, `D3`, `X8`)"
        ));
    }
    let rest: String = it.collect();
    let digits = if rest.is_empty() {
        None
    } else if rest.chars().all(|c| c.is_ascii_digit()) {
        match rest.parse::<usize>() {
            Ok(n) if n <= MAX_DIGITS => Some(n),
            _ => return Err(format!("`{shown}`: the number after `{letter}` can be at most {MAX_DIGITS}")),
        }
    } else {
        return Err(format!(
            "`{shown}`: unknown format `{s}`; Flint knows D, X, N, F, E, P and G followed by a number (e.g. `F2`)"
        ));
    };
    if letter.eq_ignore_ascii_case(&'g') && digits.is_some() {
        return Err(format!("`{shown}`: `G` takes no number in Flint (yet); use `F`, `N` or `E` with a number"));
    }
    Ok(Spec { letter, digits })
}

/// Whether the specifier fits a value of this kind.
pub fn check_spec(spec: &Spec, kind: Kind, type_name: &str) -> Result<(), String> {
    let l = spec.letter.to_ascii_uppercase();
    match kind {
        Kind::Int => Ok(()),
        Kind::Float if l == 'D' || l == 'X' => Err(format!(
            "format `{}` works only on whole numbers, but the value is `{type_name}`",
            spec.letter
        )),
        Kind::Float => Ok(()),
        Kind::Other => Err(format!(
            "format `{}` works only on numbers, but the value is `{type_name}`",
            spec.letter
        )),
    }
}

/// Pads `s` to the alignment width.
pub fn align(s: String, width: i64) -> String {
    let len = s.chars().count();
    let w = width.unsigned_abs() as usize;
    if len >= w {
        return s;
    }
    let pad = " ".repeat(w - len);
    if width > 0 {
        pad + &s
    } else {
        s + &pad
    }
}

/// A whole number for formatting: sign and magnitude plus the bit width of its type
/// (for `X` of negative numbers, which shows the two's complement like C#).
pub struct IntVal {
    pub neg: bool,
    pub mag: u128,
    pub bits: u32,
}

pub fn format_int(v: &IntVal, spec: &Spec) -> String {
    let sign = if v.neg { "-" } else { "" };
    match spec.letter {
        'D' | 'd' => format!("{sign}{:0>w$}", v.mag, w = spec.digits.unwrap_or(0)),
        'X' | 'x' => {
            let raw: u128 = if v.neg {
                let m = if v.bits >= 128 { u128::MAX } else { (1u128 << v.bits) - 1 };
                (v.mag.wrapping_neg()) & m
            } else {
                v.mag
            };
            let w = spec.digits.unwrap_or(0);
            if spec.letter == 'X' {
                format!("{raw:0>w$X}")
            } else {
                format!("{raw:0>w$x}")
            }
        }
        'G' | 'g' => format!("{sign}{}", v.mag),
        'F' | 'f' | 'N' | 'n' | 'P' | 'p' => {
            let mut digits = v.mag.to_string();
            let mut frac = String::new();
            let prec = spec.digits.unwrap_or(2);
            if matches!(spec.letter, 'P' | 'p') {
                if v.mag != 0 {
                    digits.push_str("00");
                }
            }
            frac.extend(std::iter::repeat('0').take(prec));
            fixed_text(v.neg && v.mag != 0, &digits, &frac, spec)
        }
        _ => {
            // E: through a float (enough for the shown digits).
            let f = v.mag as f64;
            format_float(if v.neg { -f } else { f }, spec)
        }
    }
}

/// Number text from sign, whole digits and fraction digits for F / N / P.
fn fixed_text(neg: bool, whole: &str, frac: &str, spec: &Spec) -> String {
    let whole = if matches!(spec.letter, 'N' | 'n' | 'P' | 'p') { group(whole) } else { whole.to_string() };
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    s.push_str(&whole);
    if !frac.is_empty() {
        s.push('.');
        s.push_str(frac);
    }
    if matches!(spec.letter, 'P' | 'p') {
        s.push_str(" %");
    }
    s
}

/// `1234567` → `1,234,567`.
fn group(digits: &str) -> String {
    let mut out = String::new();
    let n = digits.len();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Rounds the exact decimal value of |x| to `prec` fraction digits, half away from zero
/// (like .NET). Gives (whole digits, fraction digits).
fn round_fixed(x: f64, prec: usize) -> (String, String) {
    // Every f64 has a finite decimal expansion of at most 1074 fraction digits.
    let exact = format!("{:.1100}", x.abs());
    let (whole, frac) = exact.split_once('.').unwrap();
    let mut digits: Vec<u8> = whole.bytes().chain(frac.bytes().take(prec)).map(|b| b - b'0').collect();
    let next = frac.as_bytes()[prec] - b'0';
    if next >= 5 {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let split = digits.len() - prec;
    let to_s = |d: &[u8]| d.iter().map(|d| (d + b'0') as char).collect::<String>();
    let mut w = to_s(&digits[..split]);
    // Drop leading zeros, keep one.
    let trimmed = w.trim_start_matches('0');
    w = if trimmed.is_empty() { "0".to_string() } else { trimmed.to_string() };
    (w, to_s(&digits[split..]))
}

pub fn format_float(x: f64, spec: &Spec) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    match spec.letter {
        'F' | 'f' | 'N' | 'n' | 'P' | 'p' => {
            let prec = spec.digits.unwrap_or(2);
            let v = if matches!(spec.letter, 'P' | 'p') { x * 100.0 } else { x };
            let (w, f) = round_fixed(v, prec);
            let zero = w == "0" && f.bytes().all(|b| b == b'0');
            fixed_text(v < 0.0 && !zero, &w, &f, spec)
        }
        'E' | 'e' => {
            let prec = spec.digits.unwrap_or(6);
            let s = format!("{:.*e}", prec, x);
            let (m, e) = s.split_once('e').unwrap();
            let e: i32 = e.parse().unwrap();
            let sign = if e < 0 { '-' } else { '+' };
            format!("{m}{}{sign}{:03}", spec.letter, e.abs())
        }
        // G: like `print`.
        _ => format!("{x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(s: &str) -> Spec {
        parse_spec(s, "").unwrap()
    }

    #[test]
    fn floats() {
        assert_eq!(format_float(3.14159, &sp("F2")), "3.14");
        assert_eq!(format_float(0.125, &sp("F2")), "0.13");
        assert_eq!(format_float(-0.001, &sp("F2")), "0.00");
        assert_eq!(format_float(1234567.891, &sp("N2")), "1,234,567.89");
        assert_eq!(format_float(9.995, &sp("F2")), "9.99"); // 9.995 is below in binary
        assert_eq!(format_float(99.5, &sp("F0")), "100");
        assert_eq!(format_float(1234.5678, &sp("E")), "1.234568E+003");
        assert_eq!(format_float(0.00012, &sp("e2")), "1.20e-004");
        assert_eq!(format_float(0.256, &sp("P1")), "25.6 %");
    }

    #[test]
    fn ints() {
        let i = |n: i128, bits| IntVal { neg: n < 0, mag: n.unsigned_abs(), bits };
        assert_eq!(format_int(&i(7, 32), &sp("D3")), "007");
        assert_eq!(format_int(&i(-7, 32), &sp("D3")), "-007");
        assert_eq!(format_int(&i(255, 32), &sp("X")), "FF");
        assert_eq!(format_int(&i(255, 32), &sp("x4")), "00ff");
        assert_eq!(format_int(&i(-1, 32), &sp("X")), "FFFFFFFF");
        assert_eq!(format_int(&i(-1, 8), &sp("X")), "FF");
        assert_eq!(format_int(&i(1234567, 32), &sp("N0")), "1,234,567");
        assert_eq!(format_int(&i(1234, 32), &sp("N")), "1,234.00");
        assert_eq!(format_int(&i(5, 32), &sp("P0")), "500 %");
        assert_eq!(format_int(&i(12345, 32), &sp("E2")), "1.23E+004");
    }
}
